//! 在模拟窗口里走一遍用户会做的事：打开、编辑、保存、关闭、拆分、崩溃恢复。

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::Placement;
use gpui_kit::component::dock::{DockPlacement, PaneRef, PanelId};
use gpui_kit::{Action, AnyWindowHandle, AppContext as _, Context, Entity, TestAppContext, Window, px, size};
use i18n::{Lang, Msg, t};
use latexmd::actions::*;
use latexmd::editor::Tab;
use latexmd::session::Session;
use latexmd::workspace::Workspace;
use latexmd_core::recovery::Recovery;
use tempfile::TempDir;

struct App0 {
    dir: TempDir,
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

fn new_window(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workspace>) {
    let mut found = None;
    let window = cx.open_window(size(px(1200.), px(800.)), |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        found = Some(workspace.clone());
        gpui_kit::base::Root::new(workspace, window, cx)
    });
    cx.run_until_parked();
    (window.into(), found.unwrap())
}

impl App0 {
    fn new(cx: &mut TestAppContext) -> App0 {
        // 读写文件在真的后台线程里，模拟的时钟要等它们
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (recovery, _) = Recovery::open(&dir.path().join("recovery")).unwrap();
        let state = host::state::State::load(dir.path().join("state.json")).unwrap().state;
        cx.update(|cx| {
            gpui_kit::init(cx);
            latexmd::init(Session::new(Some(state), Some(recovery)), cx);
        });
        latexmd::set_language(Lang::Zh);
        let (window, workspace) = new_window(cx);
        App0 { dir, window, workspace }
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let r = cx.update_window(self.window, |_, window, cx| self.workspace.update(cx, |w, cx| f(w, window, cx)));
        cx.run_until_parked();
        r.unwrap()
    }

    fn open(&self, cx: &mut TestAppContext, paths: &[&Path]) {
        let paths = paths.iter().map(|p| p.to_path_buf()).collect();
        self.update(cx, |w, window, cx| w.open_paths(paths, window, cx));
    }

    fn act(&self, cx: &mut TestAppContext, action: impl Action) {
        cx.dispatch_action(self.window, action);
        cx.run_until_parked();
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        cx.run_until_parked();
    }

    fn active(&self, cx: &mut TestAppContext) -> Entity<Tab> {
        self.workspace.read_with(cx, |w, _| w.active().cloned()).expect("有当前标签")
    }

    fn text(&self, cx: &mut TestAppContext) -> String {
        self.active(cx).read_with(cx, |tab, cx| tab.text(cx).to_string())
    }

    fn dirty(&self, cx: &mut TestAppContext) -> bool {
        self.active(cx).read_with(cx, |tab, _| tab.dirty())
    }

    fn names(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.workspace.read_with(cx, |w, cx| w.tabs().iter().map(|t| t.read(cx).name().to_string()).collect())
    }

    /// 每个分区里有几个标签。
    fn groups(&self, cx: &mut TestAppContext) -> Vec<usize> {
        self.workspace.read_with(cx, |w, cx| {
            let mut found = vec![];
            w.dock().read(cx).layout(DockPlacement::Center).unwrap().root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, .. } = node.kind() {
                    found.push(panels.len());
                }
            });
            found
        })
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[gpui_kit::test]
async fn edit_and_save(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.tex", "\\section{引言}\r\n正文\r\n");
    app.open(cx, &[&path]);
    assert!(!app.dirty(cx));

    app.type_text(cx, "新");
    assert_eq!(app.text(cx), "新\\section{引言}\n正文\n");
    assert!(app.dirty(cx));
    app.act(cx, gpui_kit::component::input::Undo);
    assert!(!app.dirty(cx), "撤销回原样就不算没保存");

    app.type_text(cx, "新");
    app.act(cx, Save);
    assert!(!app.dirty(cx));
    assert_eq!(read(&path), "新\\section{引言}\r\n正文\r\n", "换行保持原样");
}

#[gpui_kit::test]
async fn closing_asks_about_unsaved_changes(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.md", "旧");
    app.open(cx, &[&path]);
    app.act(cx, CloseTab);
    assert!(app.names(cx).is_empty(), "没有修改就直接关");

    app.open(cx, &[&path]);
    app.type_text(cx, "新");
    app.act(cx, CloseTab);
    app.act(cx, CloseTab);
    cx.simulate_prompt_answer(t(Msg::PromptCancel));
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "连按两次只问一次");
    assert_eq!(app.names(cx), ["a.md"]);
    assert!(app.dirty(cx));

    app.act(cx, CloseTab);
    cx.simulate_prompt_answer(t(Msg::PromptSave));
    cx.run_until_parked();
    assert!(app.names(cx).is_empty());
    assert_eq!(read(&path), "新旧");

    app.open(cx, &[&path]);
    app.type_text(cx, "丢掉");
    app.act(cx, CloseTab);
    cx.simulate_prompt_answer(t(Msg::PromptDiscard));
    cx.run_until_parked();
    assert!(app.names(cx).is_empty());
    assert_eq!(read(&path), "新旧");
}

#[gpui_kit::test]
async fn closing_the_window_asks_too(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let (a, b) = (app.file("a.md", ""), app.file("b.md", ""));
    app.open(cx, &[&a, &b]);
    app.type_text(cx, "改过");
    let closed = app.update(cx, |w, window, cx| w.close_window(window, cx));
    cx.simulate_prompt_answer(t(Msg::PromptCancel));
    assert!(!closed.await);
    assert_eq!(app.names(cx).len(), 2);

    let closed = app.update(cx, |w, window, cx| w.close_window(window, cx));
    cx.simulate_prompt_answer(t(Msg::PromptSave));
    assert!(closed.await);
    assert_eq!(read(&b), "改过");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui_kit::test]
async fn new_files_ask_where_to_go(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let taken = app.file("taken.md", "别的");
    app.open(cx, &[&taken]);
    app.act(cx, NewFile);
    assert!(!app.dirty(cx), "空的新文件关掉时不用问");
    app.type_text(cx, "$x$");

    app.act(cx, Save);
    cx.simulate_new_path_selection(|_| Some(taken.clone()));
    cx.run_until_parked();
    assert!(app.dirty(cx), "不能写进另一个标签正在编辑的文件");
    assert_eq!(read(&taken), "别的");

    let path = app.dir.path().join("新.tex");
    app.act(cx, Save);
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    cx.run_until_parked();
    assert_eq!(read(&path), "$x$");
    assert_eq!(app.active(cx).read_with(cx, |t, _| t.language), latexmd_core::language::Language::Latex);
}

#[gpui_kit::test]
async fn a_file_opens_only_once(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let (a, b) = (app.file("a.md", "a"), app.file("b.md", "b"));
    app.open(cx, &[&a, &b]);
    app.open(cx, &[&a]);
    assert_eq!(app.names(cx).len(), 2);
    assert_eq!(app.text(cx), "a", "切到已经打开的标签");

    let (window, workspace) = new_window(cx);
    let second = App0 { dir: tempfile::tempdir().unwrap(), window, workspace };
    second.open(cx, &[&a]);
    assert!(second.names(cx).is_empty(), "已经在另一个窗口里打开");

    app.file("bin", "x\0y");
    app.open(cx, &[&app.dir.path().join("bin"), &app.dir.path().join("没有")]);
    assert_eq!(app.names(cx).len(), 2);
}

#[gpui_kit::test]
async fn split_and_merge(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let (a, b) = (app.file("a.md", "a"), app.file("b.md", "b"));
    app.open(cx, &[&a]);
    app.act(cx, SplitRight);
    assert_eq!(app.groups(cx), [1], "只有一个标签时不拆");

    app.open(cx, &[&b]);
    app.act(cx, SplitRight);
    assert_eq!(app.groups(cx), [1, 1]);
    app.type_text(cx, "1");
    assert_eq!(app.text(cx), "1b", "拆开以后焦点还在这个标签里");

    // 和用鼠标拖动走的是同一个接口：把 a 拖到 b 的下边
    app.update(cx, |w, window, cx| {
        let id = |tab: &Entity<Tab>| PanelId::from(tab.entity_id());
        let (a, b) = (id(&w.tabs()[0]), id(&w.tabs()[1]));
        w.dock().clone().update(cx, |dock, cx| {
            let node = dock.layout(DockPlacement::Center).unwrap().find_panel_node(b).unwrap();
            dock.split_at(node, a, Placement::Bottom, window, cx);
        });
    });
    app.type_text(cx, "2");
    assert_eq!(app.text(cx), "2a", "拖动的标签成为当前标签，焦点也跟过去");
    app.act(cx, gpui_kit::component::input::Undo);
    let b_tab = app.workspace.read_with(cx, |w, _| w.tabs()[1].clone());
    app.update(cx, |w, window, cx| w.show(&b_tab, window, cx));

    // 新文件开在当前这一组
    app.act(cx, NewFile);
    assert_eq!(app.groups(cx), [2, 1]);
    app.act(cx, NextTab);
    assert_eq!(app.text(cx), "1b");
    app.act(cx, CloseTab);
    cx.simulate_prompt_answer(t(Msg::PromptDiscard));
    cx.run_until_parked();
    app.act(cx, CloseTab);
    assert_eq!(app.groups(cx), [1], "一组关空以后自动合并");
    assert_eq!(app.names(cx), ["a.md"]);
    assert_eq!(app.text(cx), "a");
}

#[gpui_kit::test]
async fn notices_changes_on_disk(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.md", "一\n二\n三\n");
    app.open(cx, &[&path]);
    let (other, _) = new_window(cx);
    // 切到别的窗口再切回来
    let look = |cx: &mut TestAppContext| {
        for window in [other, app.window] {
            cx.update_window(window, |_, window, _| window.activate_window()).unwrap();
            cx.run_until_parked();
        }
    };
    look(cx);
    std::fs::write(&path, "别的程序写的").unwrap();
    look(cx);
    assert_eq!(app.text(cx), "别的程序写的");
    assert!(!app.dirty(cx));

    app.type_text(cx, "我");
    std::fs::write(&path, "又改了一次").unwrap();
    look(cx);
    assert!(app.dirty(cx) && app.text(cx).contains('我'), "有没保存的修改时不能换掉");

    app.act(cx, Save);
    cx.simulate_prompt_answer(t(Msg::PromptCancel));
    cx.run_until_parked();
    assert_eq!(read(&path), "又改了一次");
    app.act(cx, Save);
    cx.simulate_prompt_answer(t(Msg::PromptOverwrite));
    cx.run_until_parked();
    assert_eq!(read(&path), app.text(cx));

    std::fs::remove_file(&path).unwrap();
    look(cx);
    assert!(app.dirty(cx), "磁盘上没有了，这里是唯一的一份");
    app.act(cx, Save);
    assert_eq!(read(&path), app.text(cx));
}

#[gpui_kit::test]
async fn unsaved_text_is_kept_for_recovery(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.md", "旧");
    app.open(cx, &[&path]);
    let drafts = |cx: &mut TestAppContext| {
        cx.update(|cx| cx.global::<Session>().recovery.as_ref().unwrap().flush());
        let run = std::fs::read_dir(app.dir.path().join("recovery")).unwrap().next().unwrap().unwrap().path();
        let files = std::fs::read_dir(run).unwrap().map(|e| e.unwrap().path());
        files.filter(|p| p.extension().is_some_and(|e| e == "json")).map(|p| read(&p)).collect::<Vec<_>>()
    };
    app.type_text(cx, "新");
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    let found = drafts(cx);
    assert!(found.len() == 1 && found[0].contains("新旧"), "{found:?}");

    let draft = serde_json::from_str(&found[0]).unwrap();
    app.act(cx, Save);
    assert!(drafts(cx).is_empty(), "保存以后不再需要");

    app.update(cx, |w, window, cx| w.restore(draft, window, cx));
    assert!(app.dirty(cx));
    assert_eq!(app.text(cx), "新旧");
    assert_eq!(drafts(cx).len(), 1, "恢复出来的内容马上重新存一份");
    app.act(cx, CloseTab);
    cx.simulate_prompt_answer(t(Msg::PromptDiscard));
    cx.run_until_parked();
    assert!(drafts(cx).is_empty(), "放弃以后不能再冒出来");
}

#[gpui_kit::test]
async fn outline_follows_the_active_tab(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let (a, b) = (app.file("a.md", "# 甲\n\n## 乙\n"), app.file("b.tex", "\\section{丙}\n"));
    app.open(cx, &[&a, &b]);
    let titles = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        app.workspace
            .read_with(cx, |w, cx| w.outline().read(cx).headings().iter().map(|h| h.title.clone()).collect::<Vec<_>>())
    };
    assert_eq!(titles(cx), ["丙"]);
    app.act(cx, NextTab);
    assert_eq!(titles(cx), ["甲", "乙"]);
    app.type_text(cx, "# 新\n");
    assert_eq!(titles(cx), ["新", "甲", "乙"]);

    let outline = app.workspace.read_with(cx, |w, _| w.outline().clone());
    outline.update(cx, |_, cx| cx.emit(latexmd::sidebar::GoToLine(3)));
    cx.run_until_parked();
    let line = app.active(cx).read_with(cx, |t, cx| t.editor.read(cx).cursor_position().line);
    assert_eq!(line, 3);
}

#[gpui_kit::test]
async fn view_options_are_remembered(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.md", "正文");
    app.open(cx, &[&path]);
    let (_other, _) = new_window(cx);
    let dark = cx.update(|cx| gpui_kit::component::ActiveTheme::theme(cx).mode.is_dark());
    app.act(cx, ToggleDark);
    app.act(cx, ToggleWrap);
    app.act(cx, ToggleSidebar);

    let state = host::state::State::load(app.dir.path().join("state.json")).unwrap().state;
    assert_eq!(state.get("dark").and_then(|v| v.as_bool()), Some(!dark));
    assert_eq!(state.get("wrap").and_then(|v| v.as_bool()), Some(false));
    assert!(state.get("files").unwrap().to_string().contains("a.md"));
    let left_open = app.workspace.read_with(cx, |w, cx| w.dock().read(cx).is_dock_open(DockPlacement::Left));
    assert!(!left_open);
}
