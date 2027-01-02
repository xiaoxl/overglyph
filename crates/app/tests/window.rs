//! Goes through what a user does in a simulated window: open, edit, save, close, split, crash recovery.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::{
    Action, AnyWindowHandle, App, AppContext as _, ClipboardEntry, ClipboardItem, Context, Entity, ExternalPaths,
    Focusable as _, Image, ImageFormat, Modifiers, MouseButton, TestAppContext, VisualTestContext, Window, point, px,
    size,
};
use i18n::{Lang, Msg, fill, t};
use overglyph::actions::*;
use overglyph::dock::{Beside, Edge, PanelId};
use overglyph::editor::Tab;
use overglyph::git::{DiffEvent, GitEvent, GitPanel, State};
use overglyph::session::Session;
use overglyph::sidebar::FilesEvent;
use overglyph::workspace::Workspace;
use overglyph_core::project::Kind;
use overglyph_core::recovery::Recovery;
use overglyph_git::Change;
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
        // Files are read and written on real background threads, and the simulated clock has to wait for them
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (recovery, _) = Recovery::open(&dir.path().join("recovery")).unwrap();
        let mut state = host::state::State::load(dir.path().join("state.json")).unwrap().state;
        // The preview takes up an extra pane, so it is only on when it is being tested
        state.set("preview", false.into()).unwrap();
        // Only on when it is being tested, so other tests don't save while waiting
        state.set("auto_save", false.into()).unwrap();
        state.set("lang", "en".into()).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            let mut session = Session::new(Some(state), Some(recovery));
            session.use_settings(dir.path().join("settings.toml"));
            overglyph::init(session, cx);
        });
        overglyph::set_language(Lang::En);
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

    /// How many tabs each pane has.
    fn groups(&self, cx: &mut TestAppContext) -> Vec<usize> {
        self.workspace
            .read_with(cx, |w, cx| w.dock().read(cx).groups(cx).iter().map(|group| group.panels.len()).collect())
    }

    /// Drags a tab onto another tab with the mouse, and then down by `below`.
    fn drag(&self, cx: &mut TestAppContext, panel: PanelId, onto: PanelId, below: f32) {
        let center = |cx: &mut TestAppContext, id| {
            self.workspace.read_with(cx, |w, cx| w.dock().read(cx).tab_bounds(id, cx)).expect("标签画出来了").center()
        };
        let (from, to) = (center(cx, panel), center(cx, onto) + point(px(0.), px(below)));
        let mut cx = VisualTestContext::from_window(self.window, cx);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for step in 1..=10 {
            cx.simulate_mouse_move(from + (to - from) * (step as f32 / 10.), MouseButton::Left, Modifiers::none());
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }
}

/// The window the panel is in.
fn place(app: &App0, cx: &mut TestAppContext, id: PanelId) -> AnyWindowHandle {
    app.workspace.read_with(cx, |w, cx| w.dock().read(cx).window_of(id, cx)).expect("窗口开好了")
}

fn take_out(app: &App0, cx: &mut TestAppContext, id: PanelId) -> AnyWindowHandle {
    app.update(cx, |w, window, cx| w.dock().clone().update(cx, |dock, cx| dock.take_out(id, window, cx)));
    let out = place(app, cx, id);
    assert_ne!(out, app.window);
    out
}

/// Two projects, a and b, and a folder of notes.
struct Projects {
    a: PathBuf,
    b: PathBuf,
    notes: PathBuf,
}

impl App0 {
    fn projects(&self) -> Projects {
        for dir in ["a", "b", "notes"] {
            std::fs::create_dir(self.dir.path().join(dir)).unwrap();
        }
        self.file("a/main.tex", "\\documentclass{article}");
        self.file("a/x.md", "x");
        self.file("b/_quarto.yml", "");
        self.file("b/main.tex", "\\documentclass{article}");
        for name in ["n1", "n2", "n3"] {
            self.file(&format!("notes/{name}.md"), name);
        }
        let path = |name: &str| self.dir.path().join(name);
        Projects { a: path("a"), b: path("b"), notes: path("notes") }
    }

    fn click(&self, cx: &mut TestAppContext, event: FilesEvent) {
        let files = self.workspace.read_with(cx, |w, _| w.files().clone());
        files.update(cx, |_, cx| cx.emit(event));
        cx.run_until_parked();
    }

    fn locked(&self, cx: &mut TestAppContext) -> bool {
        self.active(cx).read_with(cx, |tab, _| tab.locked())
    }

    fn kind(&self, cx: &mut TestAppContext) -> Kind {
        self.workspace.read_with(cx, |w, _| w.kind())
    }

    fn references(&self, cx: &mut TestAppContext) -> Vec<PathBuf> {
        self.workspace.read_with(cx, |w, cx| w.files().read(cx).references().to_vec())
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
    assert_eq!(app.active(cx).read_with(cx, |t, _| t.language), overglyph_core::language::Language::Latex);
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

    // Drag into another group, then split to the bottom
    let ids = app.workspace.read_with(cx, |w, _| [0, 1].map(|i| w.tabs()[i].entity_id()));
    app.drag(cx, ids[0], ids[1], 0.);
    assert_eq!(app.groups(cx), [2]);
    app.act(cx, SplitDown);
    assert_eq!(app.groups(cx).len(), 2);
    app.type_text(cx, "2");
    assert_eq!(app.text(cx), "2a", "拖动的标签成为当前标签，焦点也跟过去");
    app.act(cx, gpui_kit::component::input::Undo);
    let b_tab = app.workspace.read_with(cx, |w, _| w.tabs()[1].clone());
    app.update(cx, |w, window, cx| w.show(&b_tab, window, cx));

    // A new file opens in the current group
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
    // Switch to another window and back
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
    outline.update(cx, |_, cx| cx.emit(overglyph::sidebar::GoToLine(3)));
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
    let settings = std::fs::read_to_string(app.dir.path().join("settings.toml")).unwrap();
    assert!(settings.contains(if dark { "theme = \"light\"" } else { "theme = \"dark\"" }), "{settings}");
    assert!(
        settings.contains("wrap = false") && settings.contains("auto_save = false"),
        "以前的选择也搬过来：{settings}"
    );
    assert!(state.get("files").unwrap().to_string().contains("a.md"));
    let left_open = app.workspace.read_with(cx, |w, cx| w.dock().read(cx).is_open(Edge::Left, cx));
    assert!(!left_open);
}

#[gpui_kit::test]
async fn files_outside_the_project_are_read_only(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let p = app.projects();
    let note = p.notes.join("n1.md");
    app.open(cx, &[&p.a, &p.a.join("x.md")]);
    app.type_text(cx, "1");
    assert_eq!(app.text(cx), "1x", "项目里的文件直接能改");
    app.act(cx, Save);

    app.open(cx, &[&note]);
    assert!(app.locked(cx));
    app.type_text(cx, "1");
    app.act(cx, Save);
    assert_eq!(app.text(cx), "n1");

    let tab = app.active(cx);
    tab.update(cx, |_, cx| cx.emit(overglyph::editor::TabEvent::AllowEdit));
    cx.run_until_parked();
    app.type_text(cx, "1");
    app.act(cx, Save);
    assert_eq!(read(&note), "1n1");

    // Applies only to this one file; once saved into the project under another name, it is a project file
    app.open(cx, &[&p.notes.join("n2.md")]);
    assert!(app.locked(cx));
    let copy = p.a.join("n2.md");
    app.act(cx, SaveAs);
    cx.simulate_new_path_selection(|_| Some(copy.clone()));
    cx.run_until_parked();
    assert!(!app.locked(cx));
    assert_eq!(read(&copy), "n2");

    // Save a new file outside the project and keep writing
    app.act(cx, NewFile);
    app.type_text(cx, "新");
    app.act(cx, Save);
    cx.simulate_new_path_selection(|_| Some(p.notes.join("新.md")));
    cx.run_until_parked();
    assert!(!app.locked(cx));
}

#[gpui_kit::test]
async fn references_open_beside_the_writing(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let p = app.projects();
    let note = |n: &str| p.notes.join(n);
    app.open(cx, &[&p.a, &p.a.join("x.md")]);
    app.click(cx, FilesEvent::AddReferences(vec![p.notes.clone(), p.a.clone(), p.notes.clone()]));
    assert_eq!(app.references(cx), std::slice::from_ref(&p.notes), "项目自己和重复的不加");

    app.click(cx, FilesEvent::OpenBeside(note("n1.md")));
    assert_eq!(app.groups(cx), [1, 1]);
    assert_eq!(app.text(cx), "x", "焦点还在正在写的文件");
    app.type_text(cx, "1");
    assert_eq!(app.text(cx), "1x");

    // There is already a reference on the side, so another click replaces it there
    app.click(cx, FilesEvent::Open(note("n2.md")));
    assert_eq!(app.groups(cx), [1, 1]);
    assert_eq!(app.names(cx), ["x.md", "n2.md"]);
    assert_eq!(app.text(cx), "1x");

    // The same when the one on the side is active; the focus stays on the side
    app.open(cx, &[&note("n2.md")]);
    app.click(cx, FilesEvent::Open(note("n3.md")));
    assert_eq!(app.names(cx), ["x.md", "n3.md"]);
    assert_eq!(app.text(cx), "n3");

    // One that was allowed to be edited is not replaced
    app.active(cx).update(cx, |_, cx| cx.emit(overglyph::editor::TabEvent::AllowEdit));
    cx.run_until_parked();
    app.open(cx, &[&p.a.join("x.md")]);
    app.click(cx, FilesEvent::Open(note("n1.md")));
    assert_eq!(app.names(cx), ["x.md", "n3.md", "n1.md"]);
    assert_eq!(app.groups(cx), [1, 2]);
    assert_eq!(app.text(cx), "1x");

    app.click(cx, FilesEvent::CopyToProject(note("n1.md")));
    assert_eq!(read(&p.a.join("n1.md")), "n1");
    assert!(!app.locked(cx));
    app.click(cx, FilesEvent::RemoveReference(p.notes.clone()));
    assert!(app.references(cx).is_empty());
    assert!(note("n1.md").exists());
}

#[gpui_kit::test]
async fn projects_remember_what_was_open(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let p = app.projects();
    app.open(cx, &[&p.a, &p.a.join("x.md"), &p.a.join("main.tex")]);
    app.click(cx, FilesEvent::AddReferences(vec![p.notes.clone()]));
    app.type_text(cx, "改");

    app.open(cx, &[&p.b]);
    cx.simulate_prompt_answer(t(Msg::PromptCancel));
    cx.run_until_parked();
    let root = |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, cx| w.root(cx).unwrap().to_owned());
    assert_eq!(root(cx), p.a, "取消就留在原来的项目");
    assert_eq!(app.names(cx).len(), 2);

    app.open(cx, &[&p.b]);
    cx.simulate_prompt_answer(t(Msg::PromptSave));
    cx.run_until_parked();
    assert_eq!(root(cx), p.b);
    assert!(app.names(cx).is_empty() && app.references(cx).is_empty());

    app.act(cx, OpenRecent(p.a.clone()));
    assert_eq!(root(cx), p.a);
    assert_eq!(app.names(cx), ["x.md", "main.tex"]);
    assert_eq!(app.references(cx), std::slice::from_ref(&p.notes));
    let recent = cx.update(|cx| cx.global::<Session>().projects().iter().map(|p| p.path.clone()).collect::<Vec<_>>());
    assert_eq!(recent, [p.a.clone(), p.b.clone()]);

    // A file saved while closing the window is also opened next time
    app.type_text(cx, "改");
    let closed = app.update(cx, |w, window, cx| w.close_window(window, cx));
    cx.simulate_prompt_answer(t(Msg::PromptSave));
    assert!(closed.await);
    let state = host::state::State::load(app.dir.path().join("state.json")).unwrap().state;
    let session = Session::new(Some(state), None);
    assert_eq!(session.project(&p.a).unwrap().files.len(), 2);
}

#[gpui_kit::test]
async fn side_sections_stay_folded(cx: &mut TestAppContext) {
    use overglyph_core::project::Section;
    let app = App0::new(cx);
    let p = app.projects();
    let folded = |cx: &mut TestAppContext| {
        app.workspace
            .read_with(cx, |w, cx| (w.files().read(cx).folded().collect::<Vec<_>>(), w.outline().read(cx).is_folded()))
    };
    app.open(cx, &[&p.a]);
    assert_eq!(folded(cx), (vec![], false));
    // Without headings only one line is left; that does not count as folded by the user
    use overglyph::dock::Panel as _;
    let slim = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        app.workspace.read_with(cx, |w, cx| w.outline().read(cx).folded())
    };
    assert_eq!(slim(cx), Some(true));
    let file = app.file("one.tex", "\\section{One}\n");
    app.open(cx, &[&p.a, &file]);
    assert_eq!(slim(cx), Some(false));
    app.update(cx, |w, _, cx| {
        w.files().clone().update(cx, |files, cx| {
            files.fold(Section::References, true, cx);
            cx.emit(FilesEvent::Folded);
        });
        w.outline().clone().update(cx, overglyph::dock::Panel::toggle_fold);
    });
    app.open(cx, &[&p.b]);
    assert_eq!(folded(cx), (vec![], false), "每个项目各记各的");
    app.open(cx, &[&p.a]);
    assert_eq!(folded(cx), (vec![Section::References], true));
    // Adding a reference unfolds the section to show it
    app.click(cx, FilesEvent::AddReferences(vec![p.notes.clone()]));
    assert_eq!(folded(cx), (vec![], true));
}

#[gpui_kit::test]
async fn the_project_kind_can_be_changed(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let p = app.projects();
    app.open(cx, &[&p.a]);
    assert_eq!(app.kind(cx), Kind::Latex);
    app.open(cx, &[&p.b]);
    assert_eq!(app.kind(cx), Kind::Quarto, "两种都有时取 Quarto");
    app.update(cx, |w, window, cx| w.set_kind(Some(Kind::Latex), window, cx));
    app.open(cx, &[&p.notes]);
    assert_eq!(app.kind(cx), Kind::Folder);
    app.open(cx, &[&p.b]);
    assert_eq!(app.kind(cx), Kind::Latex, "记得用户的选择");
    app.update(cx, |w, window, cx| w.set_kind(None, window, cx));
    assert_eq!(app.kind(cx), Kind::Quarto);

    // A newly written file turns it into a LaTeX project
    app.open(cx, &[&p.notes, &p.notes.join("n1.md")]);
    app.act(cx, NewFile);
    app.type_text(cx, "\\documentclass{article}");
    app.act(cx, Save);
    cx.simulate_new_path_selection(|_| Some(p.notes.join("主.tex")));
    cx.run_until_parked();
    assert_eq!(app.kind(cx), Kind::Latex);
}

#[gpui_kit::test]
async fn a_reference_may_be_open_in_another_window(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let p = app.projects();
    let shared = p.b.join("main.tex");
    app.open(cx, &[&p.a, &shared]);
    assert!(app.locked(cx));

    let (window, workspace) = new_window(cx);
    let second = App0 { dir: tempfile::tempdir().unwrap(), window, workspace };
    second.open(cx, &[&p.b, &shared]);
    assert_eq!(second.names(cx), ["main.tex"], "别处只读地开着，不妨碍在自己的项目里改");
    assert!(!second.locked(cx));

    app.active(cx).update(cx, |_, cx| cx.emit(overglyph::editor::TabEvent::AllowEdit));
    cx.run_until_parked();
    assert!(app.locked(cx), "不能两边同时改");
}

fn has_tex() -> bool {
    let found = ["latexmk", "lualatex"].iter().all(|c| std::process::Command::new(c).arg("--version").output().is_ok());
    if !found {
        eprintln!("没有 latexmk 或 lualatex，跳过");
    }
    found
}

/// How many engines there are for the document with this output folder.
fn waiting(out: &Path) -> usize {
    let all = std::fs::read_dir(out.with_file_name(".warmtex/latex/out")).unwrap().flatten();
    all.filter(|entry| entry.path().is_dir()).count()
}

/// Waits for the thread that renders the PDF; the simulated clock does not control it.
fn settle(cx: &mut TestAppContext) {
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
async fn builds_and_syncs_with_the_pdf(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let text = "\\documentclass{article}\n\\begin{document}\nFirst.\n\n\\input{one}\n\\end{document}\n";
    let main = app.file("p/main.tex", text);
    let one = app.file("p/one.tex", "Second.\n\nThird.\n");
    app.open(cx, &[main.parent().unwrap(), &one]);

    app.type_text(cx, "\\oops ");
    app.act(cx, Save);
    assert!(!cx.has_pending_prompt(), "保存时不问要不要信任");
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustNo));
    cx.run_until_parked();
    assert!(!main.with_file_name("out").exists());

    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    let errors = |cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| w.problems().read(cx).count(overglyph_tex::log::Level::Error))
    };
    let problems_open =
        |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, cx| w.dock().read(cx).is_open(Edge::Bottom, cx));
    assert_eq!((errors(cx), problems_open(cx)), (1, true));

    // Click a problem to jump to the file with the error
    app.open(cx, &[&main]);
    let problems = app.workspace.read_with(cx, |w, _| w.problems().clone());
    problems.update(cx, |_, cx| cx.emit(overglyph::problems::ProblemsEvent::Open(one.clone(), Some(3))));
    cx.run_until_parked();
    assert!(app.text(cx).starts_with("\\oops"));
    let line = |cx: &mut TestAppContext| {
        app.active(cx).read_with(cx, |t, cx| t.editor.read(cx).cursor_position().line as usize)
    };
    assert_eq!(line(cx), 2);

    // Save after fixing it: builds automatically and the problems panel closes
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let select = |cx: &mut TestAppContext, range: std::ops::Range<usize>| {
        editor.update(cx, |e, cx| {
            e.set_selected_range(range, cx);
            cx.notify();
        });
        cx.run_until_parked();
    };
    select(cx, 0..6);
    app.type_text(cx, "X");
    app.act(cx, Save);
    settle(cx);
    assert_eq!((errors(cx), problems_open(cx)), (0, false));
    assert_eq!(app.groups(cx), [2, 1], "PDF 在旁边");
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    assert_eq!(pdf.read_with(cx, |p, _| p.page_count()), 1);

    // Select in the body and the PDF marks it; clear the selection and the mark is gone
    let marks = |cx: &mut TestAppContext| pdf.read_with(cx, |p, _| p.marks().to_vec());
    select(cx, 0..3);
    let second = marks(cx);
    assert_eq!(second.len(), 1);
    select(cx, 0..12);
    assert_eq!(marks(cx).len(), 2);
    select(cx, 3..3);
    assert!(marks(cx).is_empty());

    // Select in the PDF and the body marks it
    let spot = second[0];
    let sync = pdf.read_with(cx, |p, _| p.sync().unwrap().clone());
    let (_, files) = sync.within(spot);
    let files: Vec<_> = files.into_iter().map(|(p, l)| (p.to_owned(), l)).collect();
    pdf.update(cx, |_, cx| cx.emit(overglyph::preview::PdfEvent::Selected(files.clone())));
    cx.run_until_parked();
    let source_marks = |cx: &mut TestAppContext| app.active(cx).read_with(cx, |t, _| t.marks());
    assert_eq!(source_marks(cx), [0]);
    app.act(cx, ToggleSync);
    assert!(source_marks(cx).is_empty());
    select(cx, 0..3);
    assert!(marks(cx).is_empty(), "关掉以后不标");
    pdf.update(cx, |_, cx| cx.emit(overglyph::preview::PdfEvent::Selected(files)));
    cx.run_until_parked();
    assert!(source_marks(cx).is_empty());

    // Locating does not depend on the switch and works in both directions
    app.act(cx, ShowInPdf);
    assert_eq!(marks(cx), second);
    pdf.update(cx, |_, cx| cx.emit(overglyph::preview::PdfEvent::Jump(main.clone(), 3)));
    cx.run_until_parked();
    assert_eq!((app.text(cx).starts_with("\\documentclass"), line(cx)), (true, 2));

    // Close the PDF panel; the next build opens it again
    app.update(cx, |w, _, cx| {
        let pdf = w.pdfs()[0].clone();
        w.dock().clone().update(cx, |dock, cx| dock.remove(pdf.entity_id(), cx));
    });
    assert!(app.workspace.read_with(cx, |w, _| w.pdfs().is_empty()));
    app.act(cx, Build);
    settle(cx);
    assert_eq!(app.workspace.read_with(cx, |w, _| w.pdfs().len()), 1);
}

#[gpui_kit::test]
async fn previews_markdown_beside_the_text(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    app.act(cx, ToggleMarkdown);
    let md = app.file("a.md", "# 标题\n\n公式 $x^2$ 和**重点**\n\n第三段\n");
    let tex = app.file("b.tex", "x");
    app.open(cx, &[&md]);
    let settle = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    };
    settle(cx);
    assert_eq!(app.groups(cx), [1, 1], "预览在旁边");
    let view = app.workspace.read_with(cx, |w, _| w.markdown().cloned()).expect("自动打开预览");
    let shown = |cx: &mut TestAppContext| view.read_with(cx, |v, _| v.prepared().text.clone());
    assert!(shown(cx).starts_with("# 标题"));

    app.type_text(cx, "新的");
    settle(cx);
    assert!(shown(cx).starts_with("新的# 标题"), "边写边更新");

    // Select a passage in the preview and the body marks it; double-click to jump there
    view.update(cx, |_, cx| cx.emit(overglyph::markdown::MarkdownEvent::Selected(8..30)));
    cx.run_until_parked();
    assert_eq!(app.active(cx).read_with(cx, |t, _| t.marks()), [0, 1, 2]);
    let at = shown(cx).find("第三段").unwrap();
    view.update(cx, |_, cx| cx.emit(overglyph::markdown::MarkdownEvent::Jump(at)));
    cx.run_until_parked();
    assert_eq!(app.active(cx).read_with(cx, |t, cx| t.editor.read(cx).cursor_position().line), 4);

    // The preview stays when switching to another format, and closes only when all Markdown files are closed
    app.open(cx, &[&tex]);
    settle(cx);
    assert!(shown(cx).starts_with("新的"));
    app.open(cx, &[&md]);
    app.act(cx, Save);
    app.act(cx, CloseTab);
    settle(cx);
    assert!(app.workspace.read_with(cx, |w, _| w.markdown().is_none()));

    // Once the user has closed it, it no longer opens automatically
    app.open(cx, &[&md]);
    assert!(app.workspace.read_with(cx, |w, _| w.markdown().is_some()));
    app.act(cx, ToggleMarkdown);
    app.act(cx, CloseTab);
    app.open(cx, &[&md]);
    settle(cx);
    assert!(app.workspace.read_with(cx, |w, _| w.markdown().is_none()));
}

#[gpui_kit::test]
async fn html_opens_in_the_web_panel(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let page = app.file("a b.html", "<title>x</title>");
    app.open(cx, &[&page]);
    app.act(cx, Build);
    assert!(cx.has_pending_prompt(), "网页里的脚本能读旁边的文件，要先信任");
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    let done = app.workspace.update(cx, |w, _| w.wait_for_build());
    done.await;
    cx.run_until_parked();
    let web = app.workspace.read_with(cx, |w, _| w.web().cloned()).expect("打开网页面板");
    assert_eq!(web.read_with(cx, |w, _| w.file()), Some(page));
    assert_eq!(app.groups(cx), [1, 1]);
    app.act(cx, ToggleWeb);
    assert!(app.workspace.read_with(cx, |w, _| w.web().is_none()));
}

#[gpui_kit::test]
async fn finds_text_in_the_project(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let (a, _) = (app.file("a.md", "一\n中心 极限 定理\n"), app.file("b.md", "定理"));
    app.open(cx, &[a.parent().unwrap()]);
    app.open(cx, &[&a]);
    app.type_text(cx, "定理");
    app.act(cx, FindInFiles);
    app.type_text(cx, "定理");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let find = app.workspace.read_with(cx, |w, _| w.find_panel().clone());
    let hits: Vec<_> = find.read_with(cx, |f, _| f.files().iter().map(|f| f.hits.len()).collect());
    assert_eq!(hits, [2, 1], "没保存的内容也搜得到");
    find.update(cx, |_, cx| cx.emit(overglyph::find::FindEvent::Open(a.clone(), 1, 14..20)));
    cx.run_until_parked();
    let selected = app.active(cx).read_with(cx, |tab, cx| {
        let editor = tab.editor.read(cx);
        editor.text().slice(editor.selected_range()).to_string()
    });
    assert_eq!(selected, "定理");
}

#[gpui_kit::test]
async fn creates_and_renames_in_the_tree(cx: &mut TestAppContext) {
    use overglyph::sidebar::FilesEvent;
    let app = App0::new(cx);
    let old = app.file("a.md", "x");
    let dir = old.parent().unwrap().to_owned();
    app.open(cx, &[&dir]);
    let files = app.workspace.read_with(cx, |w, _| w.files().clone());
    let send = |cx: &mut TestAppContext, event: FilesEvent| {
        files.update(cx, |_, cx| cx.emit(event));
        cx.run_until_parked();
    };
    send(cx, FilesEvent::AskCreate(dir.clone(), false));
    app.type_text(cx, "新.tex");
    cx.simulate_keystrokes(app.window, "enter");
    cx.run_until_parked();
    assert!(dir.join("新.tex").is_file());
    let path = |cx: &mut TestAppContext| app.active(cx).read_with(cx, |t, _| t.path.clone().unwrap());
    assert_eq!(path(cx), dir.join("新.tex"), "建好就打开");

    app.open(cx, &[&old]);
    app.type_text(cx, "没保存");
    // Select only the name, without the extension
    send(cx, FilesEvent::AskRename(old.clone()));
    app.type_text(cx, "b");
    cx.simulate_keystrokes(app.window, "enter");
    cx.run_until_parked();
    assert!(!old.exists());
    assert_eq!(path(cx), dir.join("b.md"));
    app.open(cx, &[&dir.join("b.md")]);
    app.act(cx, Save);
    assert_eq!(std::fs::read_to_string(dir.join("b.md")).unwrap(), "没保存x");

    // Must not overwrite another file
    send(cx, FilesEvent::Rename(dir.join("b.md"), dir.join("新.tex")));
    assert!(dir.join("b.md").exists());
    send(cx, FilesEvent::AskCreate(dir.clone(), false));
    app.type_text(cx, "a/b");
    cx.simulate_keystrokes(app.window, "enter");
    cx.run_until_parked();
    assert!(!dir.join("a").exists());
}

#[gpui_kit::test]
async fn completes_from_the_project(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    app.file("p/main.tex", "\\documentclass{article}\n\\label{sec:one}\n");
    app.file("p/refs.bib", "@book{knuth84, title = {The {TeX}book}, year = 1984}\n");
    let new = app.file("p/new.tex", "");
    app.open(cx, &[new.parent().unwrap(), &new]);
    cx.run_until_parked();

    let accept = |cx: &mut TestAppContext| {
        cx.simulate_keystrokes(app.window, "enter");
        cx.run_until_parked();
    };
    app.type_text(cx, "\\begin{equ");
    accept(cx);
    app.type_text(cx, "\\alp");
    accept(cx);
    assert_eq!(app.text(cx).replace("\r\n", "\n"), "\\begin{equation}\n  \\alpha\n\\end{equation}");
    let editor = app.active(cx).read_with(cx, |tab, _| tab.editor.clone());
    let clear = |cx: &mut TestAppContext| {
        editor.update(cx, |e, cx| e.set_selected_range(0..e.value().len(), cx));
    };
    clear(cx);
    app.type_text(cx, "\\cite{kn");
    accept(cx);
    assert_eq!(app.text(cx), "\\cite{knuth84}");
    clear(cx);
    app.type_text(cx, "\\ref{se");
    accept(cx);
    assert_eq!(app.text(cx), "\\ref{sec:one}");
    clear(cx);
    app.type_text(cx, "plain");
    accept(cx);
    assert_eq!(app.text(cx).replace("\r\n", "\n"), "plain\n", "平常的回车不受影响");
}

#[gpui_kit::test]
async fn finds_and_copies_in_the_pdf(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let text = "\\documentclass{article}\n\\begin{document}\nFirst word.\n\\newpage\nSecond word.\n\\end{document}\n";
    let main = app.file("p/main.tex", text);
    app.open(cx, &[main.parent().unwrap(), &main]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    settle(cx);
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    app.update(cx, |_, window, cx| pdf.update(cx, |pdf, cx| pdf.open_find(window, cx)));
    app.type_text(cx, "WORD");
    settle(cx);
    let found = |cx: &mut TestAppContext| pdf.read_with(cx, |pdf, _| pdf.found());
    assert_eq!(found(cx), Some((2, 0)));
    cx.simulate_keystrokes(app.window, "enter");
    cx.run_until_parked();
    assert_eq!(found(cx), Some((2, 1)));
    cx.simulate_keystrokes(app.window, "enter");
    cx.run_until_parked();
    assert_eq!(found(cx), Some((2, 0)), "到头以后从头开始");
    cx.simulate_keystrokes(app.window, "escape");
    cx.run_until_parked();
    assert_eq!(found(cx), None);
}

#[gpui_kit::test]
async fn closes_environments(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.tex", "");
    app.open(cx, &[&path]);
    app.type_text(cx, "\\begin{foo}");
    assert_eq!(app.text(cx), "\\begin{foo}\n  \n\\end{foo}");
    app.type_text(cx, "x{y}");
    assert_eq!(app.text(cx), "\\begin{foo}\n  x{y}\n\\end{foo}");
    app.act(cx, gpui_kit::component::input::Undo);
    app.act(cx, gpui_kit::component::input::Undo);
    assert!(app.text(cx).starts_with("\\begin{foo}"));
}

#[gpui_kit::test]
async fn toggles_comments(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.tex", "one\ntwo\n");
    app.open(cx, &[&path]);
    app.act(cx, ToggleComment);
    assert_eq!((app.text(cx), app.dirty(cx)), ("% one\ntwo\n".into(), true));
    app.type_text(cx, "X");
    assert_eq!(app.text(cx), "% Xone\ntwo\n", "光标跟着文字走");
    app.act(cx, ToggleComment);
    assert_eq!(app.text(cx), "Xone\ntwo\n");
    app.act(cx, gpui_kit::component::input::Undo);
    assert_eq!(app.text(cx), "% Xone\ntwo\n", "一次撤销");
}

#[gpui_kit::test]
async fn saves_after_a_pause(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    app.act(cx, ToggleAutoSave);
    let path = app.file("a.md", "one\n");
    app.open(cx, &[&path]);
    let wait = |cx: &mut TestAppContext, ms| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    app.type_text(cx, "X");
    wait(cx, 1500);
    app.type_text(cx, "Y");
    wait(cx, 1500);
    assert_eq!(read(&path), "one\n", "还在写");
    wait(cx, 600);
    assert_eq!((read(&path), app.dirty(cx)), ("XYone\n".into(), false));

    // Don't overwrite what another program changed, and don't show a dialog either
    app.type_text(cx, "Z");
    std::fs::write(&path, "other\n").unwrap();
    wait(cx, 2100);
    wait(cx, 2100);
    assert!(!cx.has_pending_prompt());
    assert_eq!((read(&path), app.dirty(cx)), ("other\n".into(), true));

    // A new file without a name is not saved automatically
    app.act(cx, NewFile);
    app.type_text(cx, "new");
    wait(cx, 2100);
    assert!(!cx.has_pending_prompt() && app.dirty(cx));
}

/// When the machine is busy and the wait is long, the status bar says what it is waiting for; normally it says nothing.
#[gpui_kit::test]
async fn says_why_the_pdf_is_late(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let main = app.file("main.tex", "\\documentclass{article}\n");
    app.open(cx, &[&main]);
    let said = |cx: &mut TestAppContext, cpu, ms, live, typing| {
        app.workspace.update(cx, |w, _| {
            w.pretend_wait(cpu, Duration::from_millis(ms), live, typing);
            w.wait_label()
        })
    };
    let update = |time: &str| fill(t(Msg::StatusWaitUpdate), &[("time", &time)]);
    assert_eq!(said(cx, 20.0, 2000, true, false), None);
    assert_eq!(said(cx, 20.0, 3100, true, false), Some(update("4")));
    assert_eq!(said(cx, 99.0, 1000, true, false), None);
    assert_eq!(said(cx, 99.0, 2100, true, false), Some(fill(t(Msg::StatusWaitBusy), &[("what", &update("3"))])));
    assert_eq!(said(cx, 99.0, 5900, false, false), Some(fill(t(Msg::StatusWaitRest), &[("time", &"6")])));
    assert_eq!(said(cx, 20.0, 5900, false, false), None);
    assert_eq!(said(cx, 99.0, 2100, true, true).as_deref(), Some(t(Msg::StatusWaitTyping)));
}

/// With several main files, builds the one that reads the file being written; this works without any earlier build and
/// without saving first.
#[gpui_kit::test]
async fn writing_builds_the_right_document(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let main =
        |body: &str| format!("\\documentclass{{article}}\n\\begin{{document}}\n\\input{{{body}}}\n\\end{{document}}\n");
    app.file("p/main.tex", &main("body.tex"));
    app.file("p/main_v2.tex", &main("body_v2.tex"));
    app.file("p/body.tex", "Old.\n");
    let body = app.file("p/body_v2.tex", "New.\n");
    let folder = body.parent().unwrap().to_owned();
    app.open(cx, &[&folder, &body]);
    let write = |cx: &mut TestAppContext| {
        app.type_text(cx, "Typed.\n\n\\newpage ");
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        settle(cx);
        cx.run_until_parked();
        settle(cx);
        app.workspace.read_with(cx, |w, _| w.live_note())
    };
    // Not trusted, so say so
    let off = fill(t(Msg::StatusLiveOff), &[("why", &t(Msg::StatusLiveUntrusted))]);
    assert_eq!(write(cx), Some(off));
    assert!(!folder.join("out").exists());
    cx.update(|cx| cx.global_mut::<Session>().trust(&folder)).unwrap();
    assert_eq!(write(cx), None);
    assert!(folder.join("out/main_v2.pdf").is_file() && !folder.join("out/main.pdf").exists());
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.page_count()), 3, "没存盘的也排了");
}

/// Open a project that was built before and just type: the PDF updates without a build first.
#[gpui_kit::test]
async fn writing_continues_from_the_last_result(cx: &mut TestAppContext) {
    if has_tex() {
        continue_writing("out", "", cx);
    }
}

/// The same with a `latexmkrc`, which is no reason to be slower.
#[gpui_kit::test]
async fn writing_follows_a_latexmkrc(cx: &mut TestAppContext) {
    if has_tex() {
        continue_writing("build/tex", "$pdf_mode = 1;\n$out_dir = 'build/tex';\n$clean_ext = 'bbl';\n", cx);
    }
}

/// `out`: where the results should go with this `latexmkrc`.
fn continue_writing(out: &str, rc: &str, cx: &mut TestAppContext) {
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    app.file("p/latexmkrc", rc);
    let main = app.file("p/main.tex", "\\documentclass{article}\n\\begin{document}\nOne.\n\\end{document}\n");
    // As it was before closing last time
    let job = overglyph_tex::job(&main, overglyph_tex::target::engine(&main, None, Default::default()));
    let mut before = overglyph_tex::warmtex::Session::new(job);
    before.build(overglyph_tex::warmtex::Mode::Quick, false, &Default::default(), &mut |_| {}).unwrap();
    app.open(cx, &[main.parent().unwrap(), &main]);
    cx.update(|cx| cx.global_mut::<Session>().trust(main.parent().unwrap())).unwrap();
    cx.run_until_parked();
    settle(cx);
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.page_count()), 1);
    let record = main.with_file_name(out).join("main.fdb_latexmk");
    assert!(record.is_file());
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let at = app.text(cx).find("One.").unwrap();
    editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
    app.type_text(cx, "Zero.\\newpage ");
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    settle(cx);
    assert!(app.dirty(cx) && !record.is_file());
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.page_count()), 2);
}

/// Typing in a picture updates only that picture; the document follows once the cursor has left it.
#[gpui_kit::test]
async fn previews_one_picture(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    app.act(cx, ToggleAutoSave);
    app.act(cx, ToggleAutoClose);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let text = "\\documentclass{article}\n\\usepackage{tikz}\n\\begin{document}\nText.\n\n\
                \\begin{tikzpicture}\n\\draw (0,0) -- (1,1);\n\n\\end{tikzpicture}\n\\end{document}\n";
    let main = app.file("p/main.tex", text);
    app.open(cx, &[main.parent().unwrap(), &main]);
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let pause = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        settle(cx);
    };
    let go = |cx: &mut TestAppContext, before: &str| {
        let at = app.text(cx).find(before).unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
        pause(cx);
    };
    let view = |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, _| w.sketch().cloned());
    app.act(cx, PreviewPicture);
    assert!(view(cx).is_none(), "光标不在图里");
    go(cx, "\n\\end{tikz");
    app.act(cx, PreviewPicture);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    pause(cx);
    let width = |cx: &mut TestAppContext| {
        let view =
            view(cx).unwrap_or_else(|| panic!("没有画出来：{}", overglyph_tex::warmtex::notes::all().join("\n")));
        view.read_with(cx, |view, _| view.page_width(0).unwrap())
    };
    let small = width(cx);
    assert!(small < 60., "只有这张图：{small}");

    app.act(cx, Build);
    settle(cx);
    let record = main.with_file_name("out").join("main.fdb_latexmk");
    assert!(record.is_file());
    app.type_text(cx, "\\draw (0,0) -- (5,0);");
    pause(cx);
    let large = width(cx);
    assert!(large > small + 60., "{small} → {large}");
    assert!(record.is_file(), "整篇还没有重新排");
    app.type_text(cx, "\\nope");
    pause(cx);
    assert_eq!(width(cx), large, "写错时留着原来的图");
    let note = |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, cx| w.build_notes(cx)).1;
    assert_eq!(note(cx), None, "光标还在这一行");
    go(cx, "\\draw (0,0) -- (1,1)");
    assert_eq!(note(cx), Some(fill(t(Msg::StatusHeld), &[("line", &8)])));
    go(cx, "\n\\end{tikz");
    for _ in 0..5 {
        cx.simulate_keystrokes(app.window, "backspace");
    }
    pause(cx);
    go(cx, "Text.");
    assert!(!record.is_file(), "离开图以后整篇跟上");
    let picture = view(cx).unwrap();
    picture.update(cx, |_, cx| cx.emit(overglyph::preview::PdfEvent::Closed));
    cx.run_until_parked();
    assert!(view(cx).is_none(), "关了面板，引擎也跟着结束");
}

#[gpui_kit::test]
async fn builds_quietly_while_writing(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    app.act(cx, ToggleAutoSave);
    app.act(cx, ToggleAutoClose);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let text = "One.\n\\newpage\nTwo.\n\\end{document}\n";
    app.file("p/main.tex", "\\documentclass{article}\n\\begin{document}\n\\input{body}\n");
    let body = app.file("p/body.tex", text);
    app.open(cx, &[body.parent().unwrap(), &body]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    settle(cx);
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    let state = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(2100));
        cx.run_until_parked();
        settle(cx);
        let errors = app.workspace.read_with(cx, |w, cx| {
            assert!(!w.dock().read(cx).is_open(Edge::Bottom, cx), "写的时候不弹出问题面板");
            w.problems().read(cx).count(overglyph_tex::log::Level::Error)
        });
        (errors, pdf.read_with(cx, |pdf, _| pdf.page_count()))
    };
    assert_eq!(state(cx), (0, 2));
    let notes = |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, cx| w.build_notes(cx));
    assert!(notes(cx).0.contains(" · "), "写着用了多久");
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let write = |cx: &mut TestAppContext, text: &str| {
        editor.update(cx, |e, cx| e.set_selected_range(0..e.value().len(), cx));
        app.type_text(cx, text);
    };
    let put_cursor = |cx: &mut TestAppContext, at: usize| {
        editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
        cx.run_until_parked();
    };
    // With an error: neither report nor update, even after an automatic save
    write(cx, "One.\n\n\\oops\n\nTwo.\n\\end{document}\n");
    assert_eq!(state(cx), (0, 2));
    assert!(read(&body).contains("oops"), "存了盘");
    assert_eq!(notes(cx).1, Some(fill(t(Msg::StatusHeld), &[("line", &3)])));
    // Not closed: say nothing while the cursor is still in that paragraph
    write(cx, "One $x.\n\nTwo.\n\\newpage Three.\\newpage Four.\n\\end{document}\n");
    assert_eq!(state(cx), (0, 2));
    put_cursor(cx, 3);
    assert_eq!(notes(cx).1, None);
    let faults = |cx: &mut TestAppContext| app.active(cx).read_with(cx, |tab, cx| tab.shown_faults(cx));
    assert_eq!(faults(cx), []);
    put_cursor(cx, 12);
    let open = fill(t(Msg::StatusOpen), &[("line", &1), ("what", &"$")]);
    assert_eq!((notes(cx).1, faults(cx)), (Some(open.clone()), vec![(0, open)]));
    // Closed: updates without saving
    put_cursor(cx, 6);
    app.type_text(cx, "$");
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    settle(cx);
    assert!(app.dirty(cx));
    assert_eq!((pdf.read_with(cx, |pdf, _| pdf.page_count()), notes(cx).1), (3, None));
    assert_eq!(state(cx), (0, 3));
    // Saving by hand builds and lists the errors; it still updates despite the errors
    write(cx, "One.\\newpage Two.\\newpage Three.\\newpage Four.\n\n\\oops\n\n\\end{document}\n");
    app.act(cx, Save);
    assert_eq!(state(cx), (1, 4));
    assert!(!notes(cx).0.contains(t(Msg::StatusBuildFailed)), "PDF 是新的：{}", notes(cx).0);
    // The error is marked in the body and moves along with the text; once that line is changed, the mark is gone
    let oops = |line: usize| vec![(line, "Undefined control sequence. \\oops".to_owned())];
    assert_eq!(faults(cx), oops(2));
    // Hover over it to see what the error is
    put_cursor(cx, 0);
    let row = editor.read_with(cx, |e, _| e.row_bounds(2).unwrap());
    let to = point(row.origin.x + px(70.), row.center().y);
    VisualTestContext::from_window(app.window, cx).simulate_mouse_move(to, None, Modifiers::none());
    assert!(editor.read_with(cx, |e, _| e.diagnostic_popover().is_some()));
    put_cursor(cx, 0);
    app.type_text(cx, "Zero.\n\n");
    assert_eq!(faults(cx), oops(4));
    let at = app.text(cx).find("\\oops").unwrap();
    put_cursor(cx, at);
    app.type_text(cx, "Fixing ");
    assert_eq!(faults(cx), []);
    write(cx, "One.\n\n\\oops\n\n\\end{document}\n");
    assert_eq!(state(cx), (1, 1));
}

/// When a new PDF arrives, it follows the place being written; after the user turns pages it stays put, and follows
/// again once they type.
#[gpui_kit::test]
async fn the_pdf_follows_the_writing(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let pages: String = (0..9).map(|i| format!("Page {i}.\n\\newpage\n")).collect();
    let main = app.file(
        "p/main.tex",
        &format!("\\documentclass{{article}}\n\\begin{{document}}\n{pages}End.\n\\end{{document}}\n"),
    );
    app.open(cx, &[main.parent().unwrap(), &main]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    settle(cx);
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    let place = |cx: &mut TestAppContext| pdf.read_with(cx, |pdf, _| pdf.place());
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let write = |cx: &mut TestAppContext, before: &str| {
        let at = app.text(cx).find(before).unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
        app.type_text(cx, "More words. ");
    };
    let wait = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        settle(cx);
        settle(cx);
    };
    assert_eq!(place(cx), 0.);
    write(cx, "Page 6");
    wait(cx);
    let six = place(cx);
    assert!(six > 1000., "{six}");
    write(cx, "Page 6");
    wait(cx);
    assert_eq!(place(cx), six, "看得见就不动");
    // After typing, go back to the first page before the result arrives
    write(cx, "Page 8");
    let first = pdf.read_with(cx, |pdf, _| pdf.sync().unwrap().nearest(&main, 3)).unwrap();
    pdf.update(cx, |pdf, cx| pdf.mark(vec![first], true, cx));
    let top = place(cx);
    assert!(top < six);
    wait(cx);
    assert_eq!(place(cx), top, "自己翻过");
    app.act(cx, Save);
    wait(cx);
    assert_eq!(place(cx), top, "保存不算打字");
    write(cx, "Page 8");
    wait(cx);
    assert!(place(cx) > six);
}

/// Saving while a build while typing is running: nothing is lost, and the final result is the saved version.
#[gpui_kit::test]
async fn saving_takes_over_from_writing(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let main =
        app.file("p/main.tex", "\\documentclass{article}\n\\begin{document}\nSee \\ref{a}.\n\n\\end{document}\n");
    app.open(cx, &[main.parent().unwrap(), &main]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    settle(cx);
    let aux = || std::fs::read_to_string(main.with_file_name("out").join("main.aux")).unwrap();
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    // After typing stops, while typesetting, and after typesetting is done
    for (i, wait) in [0, 301, 301].into_iter().enumerate() {
        let at = app.text(cx).find("\\end{document}").unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
        app.type_text(cx, &format!("\\section{{S{i}}}\\label{{s{i}}}\n"));
        cx.executor().advance_clock(Duration::from_millis(wait));
        if i == 2 {
            cx.run_until_parked();
            settle(cx);
        }
        app.act(cx, Save);
        cx.run_until_parked();
        settle(cx);
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        settle(cx);
        assert!(!app.dirty(cx));
        assert!(aux().contains(&format!("newlabel{{s{i}}}")), "{i}：{}", aux());
    }
}

#[gpui_kit::test]
async fn closes_brackets_and_maths(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.file("a.tex", "");
    app.open(cx, &[&path]);
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let write = |cx: &mut TestAppContext, text: &str| {
        editor.update(cx, |e, cx| e.set_selected_range(0..e.value().len(), cx));
        app.act(cx, gpui_kit::component::input::Backspace);
        for c in text.chars() {
            app.type_text(cx, &c.to_string());
        }
        (app.text(cx), editor.read_with(cx, |e, _| e.cursor()))
    };
    for (typed, text, cursor) in [
        ("$", "$$", 1),
        ("A $x$ b", "A $x$ b", 7),
        ("\\[", "\\[\\]", 2),
        ("\\[x\\]", "\\[x\\]", 5),
        ("\\(x\\)", "\\(x\\)", 5),
        ("$\\left(", "$\\left(\\right)$", 7),
        ("$\\left\\{", "$\\left\\{\\right\\}$", 8),
        ("$\\left[x\\right]$", "$\\left[x\\right]$", 16),
        ("\\emph{", "\\emph{}", 6),
        ("a \\$5", "a \\$5", 5),
        ("don't", "don't", 5),
    ] {
        assert_eq!(write(cx, typed), (text.to_owned(), cursor), "{typed}");
    }
    app.act(cx, ToggleAutoClose);
    assert_eq!(write(cx, "$"), ("$".to_owned(), 1));
}

/// Numbers in the outline and completion: available without building or saving, and checked against the real ones after
/// a build.
#[gpui_kit::test]
async fn numbers_show_before_building(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let main = app.file(
        "p/main.tex",
        "\\documentclass{article}\n\\begin{document}\n\\section{One}\\label{one}\n\\input{two}\n\\end{document}\n",
    );
    let two = app.file("p/two.tex", "\\section{Two}\\label{two}\n\\begin{equation}\\label{e}x\\end{equation}\n");
    app.open(cx, &[main.parent().unwrap(), &main, &two]);
    let outline = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        let read = |w: &Workspace, cx: &App| {
            let outline = w.outline().read(cx);
            outline.headings().iter().map(|h| format!("{} {}", h.number, h.title)).collect::<Vec<_>>()
        };
        app.workspace.read_with(cx, read)
    };
    let label = |key: &str, cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, _| w.label_meaning(key)).unwrap_or_default()
    };
    assert_eq!(outline(cx), ["2 Two"]);
    assert_eq!(
        (label("one", cx), label("e", cx)),
        (fill(t(Msg::NumberSection), &[("number", &1)]), fill(t(Msg::NumberEquation), &[("number", &1)]))
    );

    // Add a section in an earlier file, not saved yet
    app.act(cx, NextTab);
    assert_eq!(outline(cx), ["1 One"]);
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let at = app.text(cx).find("\\section").unwrap();
    editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
    app.type_text(cx, "\\section*{No}\n\\section{Zero}\n");
    assert_eq!(outline(cx), [" No", "1 Zero", "2 One"]);
    app.act(cx, NextTab);
    assert_eq!(outline(cx), ["3 Two"]);

    if !has_tex() {
        return;
    }
    // If the number format was customized, only the real numbers are used after a build
    app.act(cx, NextTab);
    let at = app.text(cx).find("\\begin{document}").unwrap();
    editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
    app.type_text(cx, "\\renewcommand{\\thesection}{\\Roman{section}}\n");
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    settle(cx);
    assert_eq!(outline(cx), [" No", " Zero", " One"]);
    assert_eq!(label("one", cx), fill(t(Msg::NumberSection), &[("number", &"II")]));
    assert_eq!(label("e", cx), fill(t(Msg::NumberEquation), &[("number", &1)]));
}

#[gpui_kit::test]
async fn saving_uses_the_waiting_engine(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let main = app.file(
        "p/main.tex",
        "\\documentclass{article}\n\\begin{document}\n\\section{One}\\label{one}See \\ref{one}.\n\\end{document}\n",
    );
    app.open(cx, &[main.parent().unwrap(), &main]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    settle(cx);
    let out = main.with_file_name("out");
    // Only exists after latexmk has built
    let record = out.join("main.fdb_latexmk");
    assert!(record.is_file() && waiting(&out) > 0);

    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let replace = |from: &str, to: &str, cx: &mut TestAppContext| {
        let at = app.text(cx).find(from).unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(at..at + from.len(), cx));
        app.type_text(cx, to);
        app.act(cx, Save);
        cx.run_until_parked();
        settle(cx);
        app.workspace.read_with(cx, |w, cx| w.problems().read(cx).count(overglyph_tex::log::Level::Error))
    };
    let time = || std::fs::metadata(out.join("main.pdf")).unwrap().modified().unwrap();
    let before = time();
    assert_eq!(replace("See", "Look at", cx), 0);
    assert!(!record.exists() && time() > before, "只改文字，不用 latexmk");
    // The same when typing on or adding a subsection: the numbers were computed in advance
    let before = time();
    assert_eq!(replace("Look at", "Hm, see", cx), 0);
    assert!(!record.exists() && time() > before);
    assert_eq!(replace("\\section{One}", "\\section{Zero}\\section{One}", cx), 0);
    assert!(!record.exists());
    assert!(std::fs::read_to_string(out.join("main.aux")).unwrap().contains("\\newlabel{one}{{2}{1}"));
    // Page numbers can't be computed, so the standby engine runs another pass
    assert_eq!(replace("Hm", "\\newpage Hm\\label{hm}", cx), 0);
    assert!(!record.exists());
    assert!(std::fs::read_to_string(out.join("main.aux")).unwrap().contains("\\newlabel{hm}{{2}{2}"));

    // With automatic builds off, end the standby engines and use only latexmk
    assert!(waiting(&out) > 0);
    app.act(cx, BuildByHand);
    cx.run_until_parked();
    for _ in 0..200 {
        if waiting(&out) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(waiting(&out), 0);
    let before = time();
    assert_eq!(replace("Hm", "Well", cx), 0);
    assert!(time() == before, "保存也不编译");
    app.act(cx, Build);
    cx.run_until_parked();
    settle(cx);
    assert!(record.exists() && time() > before && waiting(&out) == 0);
    app.act(cx, BuildWhileTyping);
    cx.run_until_parked();
    assert_eq!(replace("Well", "Now", cx), 0);
    assert_eq!(replace("Now", "Then", cx), 0);
    assert!(!record.exists(), "打开又能用");
    assert_eq!(replace("Then", "\\oops", cx), 1, "写错了照样会说");
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    // On Windows, the newline written into a one-line file is CRLF
    String::from_utf8_lossy(&output.stdout).trim().replace("\r\n", "\n")
}

/// Sets the name only in this repository, without touching the local machine's settings.
fn sign(dir: &Path, name: &str) {
    for (key, value) in
        [("user.name", name), ("user.email", "t@example.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")]
    {
        git(dir, &["config", key, value]);
    }
}

impl App0 {
    fn git(&self, cx: &mut TestAppContext) -> Entity<GitPanel> {
        self.workspace.read_with(cx, |w, _| w.git_panel().clone())
    }

    /// Does something in the Git panel and waits until it is done.
    fn git_do(&self, cx: &mut TestAppContext, event: GitEvent) {
        self.git(cx).update(cx, |_, cx| cx.emit(event));
        self.git_done(cx);
    }

    fn git_done(&self, cx: &mut TestAppContext) {
        for _ in 0..500 {
            cx.run_until_parked();
            if !self.git(cx).read_with(cx, |git, _| git.busy()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        settle(cx);
        assert!(!self.git(cx).read_with(cx, |git, _| git.busy()));
    }

    fn git_commit(&self, cx: &mut TestAppContext, message: &str) {
        let git = self.git(cx);
        self.update(cx, |_, window, cx| git.update(cx, |git, cx| git.set_message(message, window, cx)));
        self.git_do(cx, GitEvent::Commit);
    }

    fn git_files(&self, cx: &mut TestAppContext) -> Vec<(String, Change)> {
        self.git(cx).read_with(cx, |git, _| {
            let (_, status) = git.ready().expect("可以用 Git");
            status.files.iter().map(|f| (f.path.to_string_lossy().replace('\\', "/"), f.change)).collect()
        })
    }

    fn git_error(&self, cx: &mut TestAppContext) -> Option<String> {
        self.git(cx).read_with(cx, |git, _| git.error().map(str::to_owned))
    }

    fn git_file(&self, cx: &mut TestAppContext, name: &str) -> overglyph_git::File {
        self.git(cx).read_with(cx, |git, _| {
            git.ready().unwrap().1.files.iter().find(|f| f.path == Path::new(name)).cloned().expect("有改动")
        })
    }
}

#[gpui_kit::test]
async fn keeps_a_paper_in_git(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let dir = app.projects().a;
    app.open(cx, &[&dir]);
    settle(cx);
    assert_eq!(app.git(cx).read_with(cx, |git, _| git.state().clone()), State::NoRepo);

    app.git_do(cx, GitEvent::Init);
    sign(&dir, "甲");
    let added = |name: &str| (name.to_owned(), Change::Added);
    assert_eq!(app.git_files(cx), [added(".gitignore"), added("main.tex"), added("x.md")]);

    // Unselected files are not committed; open files are saved first
    app.open(cx, &[&dir.join("main.tex")]);
    app.type_text(cx, "% 开头\n");
    app.git(cx).update(cx, |git, cx| git.choose(Path::new("x.md"), false, cx));
    app.git_commit(cx, "第一次");
    assert_eq!(app.git_error(cx), None);
    assert_eq!(git(&dir, &["log", "--format=%s"]), "第一次");
    assert_eq!(git(&dir, &["show", "HEAD:main.tex"]), "% 开头\n\\documentclass{article}");
    assert_eq!(app.git_files(cx), [added("x.md")]);
    assert_eq!(app.git(cx).read_with(cx, |git, cx| git.message(cx)), "", "提交以后说明清空");

    app.git(cx).update(cx, |git, cx| git.choose(Path::new("x.md"), true, cx));
    // The shortcut works too; without a message nothing is committed
    app.act(cx, ShowGit);
    cx.simulate_keystrokes(app.window, "ctrl-enter");
    app.git_done(cx);
    assert_eq!(git(&dir, &["rev-list", "--count", "HEAD"]), "1");
    app.type_text(cx, "第二次");
    cx.simulate_keystrokes(app.window, "ctrl-enter");
    app.git_done(cx);
    assert_eq!(git(&dir, &["log", "-1", "--format=%s", "--name-only"]), "第二次\n\nx.md");
    app.open(cx, &[&dir.join("main.tex")]);

    // The diff updates on save
    app.type_text(cx, "新的一行\n");
    app.act(cx, Save);
    settle(cx);
    let file = app.git_file(cx, "main.tex");
    assert_eq!(file.change, Change::Modified);
    app.git_do(cx, GitEvent::Show(file.clone()));
    let rows = |cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| w.diff().expect("打开了对比").read(cx).rows().len())
    };
    let before = rows(cx);
    assert!(before > 0);
    app.type_text(cx, "又一行\n");
    app.act(cx, Save);
    settle(cx);
    assert_eq!(rows(cx), before + 1);

    // Discard changes: asks first, and the open file changes along
    app.git(cx).update(cx, |_, cx| cx.emit(GitEvent::Discard(file.clone())));
    settle(cx);
    cx.simulate_prompt_answer(t(Msg::PromptCancel));
    settle(cx);
    assert!(app.text(cx).contains("又一行"), "取消就什么也不做");
    app.git(cx).update(cx, |_, cx| cx.emit(GitEvent::Discard(file)));
    settle(cx);
    cx.simulate_prompt_answer(t(Msg::GitDiscardOk));
    app.git_done(cx);
    assert_eq!(app.text(cx), "% 开头\n\\documentclass{article}");
    assert!(!app.dirty(cx));
    assert_eq!(rows(cx), 0, "和上次提交一样了");
}

#[gpui_kit::test]
async fn shares_a_paper_through_a_remote(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let dir = app.projects().a;
    let (remote, other) = (app.dir.path().join("remote.git"), app.dir.path().join("other"));
    git(app.dir.path(), &["init", "--bare", "-b", "main", "remote.git"]);
    app.open(cx, &[&dir, &dir.join("x.md")]);
    settle(cx);
    app.git_do(cx, GitEvent::Init);
    git(&dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    sign(&dir, "甲");
    app.git_commit(cx, "第一次");
    app.git_do(cx, GitEvent::Connect(remote.to_string_lossy().into_owned()));
    app.git_do(cx, GitEvent::Push);
    assert_eq!(app.git_error(cx), None);

    // Someone else made changes; after pulling, the open file changes along
    git(app.dir.path(), &["clone", "-q", "remote.git", "other"]);
    sign(&other, "乙");
    let theirs = |text: &str| {
        std::fs::write(other.join("x.md"), text).unwrap();
        git(&other, &["commit", "-qam", "乙的修改"]);
        git(&other, &["push", "-q"]);
    };
    theirs("乙写的");
    app.git_do(cx, GitEvent::Pull);
    assert_eq!(app.git_error(cx), None);
    assert_eq!(app.text(cx), "乙写的");

    // Both sides changed the same line: the push is rejected, and the pull asks first and then lists the conflicts
    theirs("乙又写的");
    app.type_text(cx, "甲：");
    app.act(cx, Save);
    settle(cx);
    app.git_commit(cx, "甲的修改");
    app.git_do(cx, GitEvent::Push);
    assert_eq!(app.git_error(cx).as_deref(), Some(t(Msg::GitRejected)));
    let conflict = |cx: &mut TestAppContext| {
        app.git_do(cx, GitEvent::Pull);
        cx.simulate_prompt_answer(t(Msg::GitMergeOk));
        app.git_done(cx);
        assert_eq!(app.git_error(cx), None);
        assert_eq!(app.git_files(cx), [("x.md".to_owned(), Change::Conflict)]);
        assert!(app.text(cx).contains("<<<<<<< "), "打开着的文件里能看到冲突");
    };
    conflict(cx);

    // Abort the merge and go back to how it was
    app.git(cx).update(cx, |_, cx| cx.emit(GitEvent::AbortMerge));
    settle(cx);
    cx.simulate_prompt_answer(t(Msg::GitAbort));
    app.git_done(cx);
    assert_eq!(app.text(cx), "甲：乙写的");
    assert_eq!(app.git_files(cx), []);

    // Once more: committing is refused while markers remain, and works only after they are resolved
    conflict(cx);
    app.git_do(cx, GitEvent::Commit);
    assert!(app.git_error(cx).is_some_and(|e| e.contains("x.md")));
    std::fs::write(dir.join("x.md"), "一起写的").unwrap();
    app.git_do(cx, GitEvent::Commit);
    assert_eq!(app.git_error(cx), None);
    app.git_do(cx, GitEvent::Push);
    assert_eq!(app.git_error(cx), None);
    git(&other, &["pull", "-q"]);
    assert_eq!(read(&other.join("x.md")), "一起写的");
}

/// Merges a branch, with and without conflicts, deletes it, and clones the whole thing.
#[gpui_kit::test]
async fn merges_deletes_and_clones(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let (dir, to) = (app.projects().a, app.dir.path().join("to"));
    std::fs::create_dir(&to).unwrap();
    app.open(cx, &[&dir, &dir.join("x.md")]);
    settle(cx);
    app.git_do(cx, GitEvent::Init);
    git(&dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    sign(&dir, "甲");
    app.git_commit(cx, "第一次");
    let branch = |name: &str| overglyph_git::Branch { name: name.into(), remote: false };
    let write = |cx: &mut TestAppContext, text: &str| {
        app.type_text(cx, text);
        app.act(cx, Save);
        settle(cx);
        app.git_commit(cx, text);
        assert_eq!(app.git_error(cx), None);
    };
    app.git_do(cx, GitEvent::NewBranch("draft".into()));
    write(cx, "草稿");
    app.git_do(cx, GitEvent::Switch(branch("main")));
    assert_eq!(app.text(cx), "x");
    let delete = |cx: &mut TestAppContext, detail: &str, answer: Msg| {
        app.git_do(cx, GitEvent::DeleteBranch("draft".into()));
        let (_, said) = cx.pending_prompt().expect("先问");
        assert_eq!(said, detail);
        cx.simulate_prompt_answer(t(answer));
        app.git_done(cx);
    };
    delete(cx, &fill(t(Msg::GitDeleteLost), &[("n", &1)]), Msg::PromptCancel);
    app.git_do(cx, GitEvent::Merge(branch("draft")));
    assert_eq!((app.git_error(cx), app.text(cx)), (None, "草稿x".into()), "打开的文件跟着变");

    app.git_do(cx, GitEvent::Switch(branch("draft")));
    write(cx, "甲");
    app.git_do(cx, GitEvent::Switch(branch("main")));
    write(cx, "乙");
    app.git_do(cx, GitEvent::Merge(branch("draft")));
    assert_eq!(app.git_files(cx), [("x.md".to_owned(), Change::Conflict)]);
    let message = |cx: &mut TestAppContext| app.git(cx).read_with(cx, |git, cx| git.message(cx));
    assert_eq!(message(cx), fill(t(Msg::GitMergeBranchMessage), &[("name", &"draft")]));
    app.git(cx).update(cx, |_, cx| cx.emit(GitEvent::AbortMerge));
    settle(cx);
    cx.simulate_prompt_answer(t(Msg::GitAbort));
    app.git_done(cx);
    assert_eq!(message(cx), "");
    git(&dir, &["merge", "-q", "-X", "ours", "draft"]);
    delete(cx, t(Msg::GitDeleteSafe), Msg::GitDeleteOk);
    assert_eq!(app.git_error(cx), None);
    assert_eq!(git(&dir, &["branch", "--format=%(refname:short)"]), "main");

    app.act(cx, CloneRepository);
    assert!(app.git(cx).read_with(cx, |git, _| git.asking() == Some(overglyph::git::Form::Clone)));
    app.git_do(cx, GitEvent::Clone("nothing".into()));
    assert_eq!(app.git_error(cx).as_deref(), Some(t(Msg::GitNoAddress)));
    app.git_do(cx, GitEvent::Clone(format!("git clone {}", dir.display())));
    let place = to.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![place]));
    app.git_done(cx);
    settle(cx);
    assert_eq!(app.git_error(cx), None);
    let root = app.git(cx).read_with(cx, |git, _| git.ready().expect("直接可用").0.root.clone());
    assert_eq!(root, to.join("a"));
}

/// Lines that differ from the last commit are marked next to the line numbers; the marks change while typing and are
/// gone after committing.
#[gpui_kit::test]
async fn marks_the_lines_that_changed(cx: &mut TestAppContext) {
    use overglyph_git::diff::Lines;
    let app = App0::new(cx);
    let dir = app.projects().a;
    let file = dir.join("main.tex");
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
    app.open(cx, &[&dir, &file]);
    settle(cx);
    let changes = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(300));
        settle(cx);
        settle(cx);
        app.active(cx).read_with(cx, |tab, _| tab.changes().to_vec())
    };
    assert_eq!(changes(cx), [], "没有用 Git");
    app.git_do(cx, GitEvent::Init);
    sign(&dir, "甲");
    assert_eq!(changes(cx), [], "新文件不标");
    app.git_commit(cx, "第一次");
    assert_eq!(app.git_error(cx), None);
    assert_eq!(changes(cx), []);
    // Marked before saving
    app.type_text(cx, "new\nchanged ");
    assert_eq!(changes(cx), [Lines::Changed(0..2)]);
    let editor = app.active(cx).read_with(cx, |tab, _| tab.editor.clone());
    app.update(cx, |_, window, cx| editor.update(cx, |e, cx| e.replace_all("one\nthree\nfour\n", window, cx)));
    assert_eq!(changes(cx), [Lines::Removed(1), Lines::Added(2..3)]);
    app.act(cx, Save);
    assert_eq!(changes(cx).len(), 2, "存盘不算提交");
    app.git_commit(cx, "第二次");
    assert_eq!(app.git_error(cx), None);
    assert_eq!(changes(cx), [], "提交以后");
}

/// The command palette: type a few characters, press Enter, and the focus returns to the body.
#[gpui_kit::test]
async fn finds_commands(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let file = app.file("a.tex", "one");
    app.open(cx, &[&file]);
    app.type_text(cx, "two ");
    let choose = |cx: &mut TestAppContext, query: &str| {
        let state = app.update(cx, |w, window, cx| w.show_commands(window, cx)).expect("没有别的对话框");
        cx.run_until_parked();
        assert!(app.update(cx, |w, window, cx| w.show_commands(window, cx)).is_none(), "不叠着开");
        app.update(cx, |_, window, cx| state.update(cx, |state, cx| state.set_query(query, window, cx)));
        cx.run_until_parked();
        assert!(state.read_with(cx, |state, _| state.matched_count()) > 0, "{query}");
        cx.simulate_keystrokes(app.window, "enter");
        cx.run_until_parked();
        settle(cx);
    };
    choose(cx, "undo");
    assert_eq!(app.text(cx), "one", "撤销的是正文");
    let wrap = |cx: &mut TestAppContext| cx.update(|cx| cx.global::<Session>().settings().wrap);
    let before = wrap(cx);
    choose(cx, t(Msg::CommandToggleWrap));
    assert_eq!(wrap(cx), !before);
}

#[gpui_kit::test]
async fn runs_git_only_where_allowed(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let dir = app.projects().a;
    git(&dir, &["init", "-q"]);
    // A repository's settings can make `git status` run a program
    git(&dir, &["config", "core.fsmonitor", "touch ran; false"]);
    app.open(cx, &[&dir]);
    settle(cx);
    let allowed = |cx: &mut TestAppContext| app.git(cx).read_with(cx, |git, _| git.ready().is_some());
    assert!(!allowed(cx));
    assert!(!dir.join("ran").exists(), "没有允许，什么都不运行");
    git(&dir, &["config", "--unset", "core.fsmonitor"]);
    app.git_do(cx, GitEvent::Allow);
    assert!(allowed(cx));
    // Remembered, so it doesn't ask again
    assert!(cx.read(|cx| cx.global::<Session>().allows_git()(&dir)));
}

#[gpui_kit::test]
async fn follows_the_settings_file(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let path = app.dir.path().join("settings.toml");
    let folder = app.dir.path().join("项目");
    std::fs::create_dir(&folder).unwrap();
    app.open(cx, &[&folder]);
    app.act(cx, OpenSettingsFile);
    let text = app.text(cx);
    assert!(text.contains("# Wrap long lines\nwrap = true") && text.contains("auto_save = false"), "{text}");
    let locked = app.active(cx).read_with(cx, |tab, _| tab.locked());
    assert!(!locked, "设置文件在项目以外，也能直接改");

    // All tests share the UI language, so it must be set explicitly; otherwise it follows the system and affects other
    // tests running at the same time
    let write = |app: &App0, cx: &mut TestAppContext, text: &str| {
        let editor = app.active(cx).read_with(cx, |tab, _| tab.editor.clone());
        app.update(cx, |_, window, cx| editor.update(cx, |e, cx| e.set_value(text.to_owned(), window, cx)));
        app.act(cx, Save);
    };
    let font = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let theme = gpui_kit::component::ActiveTheme::theme(cx);
            (theme.mono_font_family.to_string(), theme.mono_font_size, theme.mode.is_dark())
        })
    };
    write(
        &app,
        cx,
        "# 我的\neditor_font = \"Fira Code\"\neditor_font_size = 20\ntheme = \"dark\"\ntab_width = 4\nauto_save = false\nlanguage = \"en\"\n",
    );
    assert_eq!(font(cx), ("Fira Code".to_owned(), px(20.), true));

    // With one wrong entry, the others still take effect and this one keeps its value
    write(
        &app,
        cx,
        "editor_font_size = \"大\"\ntheme = \"light\"\ntab_width = 4\nauto_save = false\nlanguage = \"en\"\n",
    );
    let (name, size, dark) = font(cx);
    assert_eq!((name == "Fira Code", size, dark), (false, px(20.), false));

    app.act(cx, FontLarger);
    assert_eq!(font(cx).1, px(21.));
    let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
    assert!(text.starts_with("editor_font_size = 21\ntheme = \"light\"\n"), "{text}");
    assert!(app.text(cx).starts_with("editor_font_size = 21\n"), "打开着的设置文件跟上");
    app.act(cx, FontReset);
    assert_eq!(font(cx).1, px(14.));
}

#[gpui_kit::test]
async fn asks_once_whether_to_trust_a_folder(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let p = app.projects();
    cx.update(|cx| cx.global_mut::<Session>().ask = true);
    let trusted = |cx: &mut TestAppContext, path: &Path| cx.read(|cx| cx.global::<Session>().trusts(path));

    app.open(cx, &[&p.a]);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    assert!(trusted(cx, &p.a) && cx.read(|cx| cx.global::<Session>().allows_git()(&p.a)), "Git 也不用再问");

    app.open(cx, &[&p.b]);
    cx.simulate_prompt_answer(t(Msg::PromptTrustNo));
    cx.run_until_parked();
    assert!(!trusted(cx, &p.b));
    app.open(cx, &[&p.a]);
    app.open(cx, &[&p.b]);
    assert!(!cx.has_pending_prompt(), "回答过就不再问");
}

#[gpui_kit::test]
async fn builds_the_main_file_the_user_chose(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    let root = app.dir.path().join("p");
    std::fs::create_dir(&root).unwrap();
    let text = "\\documentclass{article}\n\\begin{document}\nText.\n\\end{document}\n";
    let (paper, slides) = (app.file("p/paper.tex", text), app.file("p/slides.tex", text));
    cx.update(|cx| cx.global_mut::<Session>().trust(&root)).unwrap();
    app.open(cx, &[&root, &slides]);
    let files = app.workspace.read_with(cx, |w, _| w.files().clone());
    files.update(cx, |_, cx| cx.emit(FilesEvent::SetMain(paper.clone())));
    cx.run_until_parked();
    app.act(cx, Build);
    settle(cx);
    assert!(root.join("out/paper.pdf").exists() && !root.join("out/slides.pdf").exists(), "写着别的也编译指定的");
    let saved = cx.read(|cx| cx.global::<Session>().project(&root).unwrap().entry.clone());
    assert_eq!(saved, Some(paper));

    app.update(cx, |w, window, cx| w.set_entry(None, window, cx));
    app.act(cx, Build);
    settle(cx);
    assert!(root.join("out/slides.pdf").exists(), "自动：编译正在写的");
}

/// A 2×1 BMP, the format of Windows screenshots.
fn bitmap() -> Vec<u8> {
    let mut out = b"BM".to_vec();
    let header = [62u32, 0, 54, 40, 2, 1, 1 | 24 << 16, 0, 8, 0, 0, 0, 0];
    out.extend(header.iter().flat_map(|n| n.to_le_bytes()));
    out.extend([0, 0, 255, 255, 0, 0, 0, 0]);
    out
}

#[gpui_kit::test]
async fn pastes_pictures(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let root = app.dir.path().join("paper");
    std::fs::create_dir_all(root.join("ch")).unwrap();
    let main = "\\documentclass{article}\n\\begin{document}\n\\include{ch/one}\n\\end{document}\n";
    let (main, one) = (app.file("paper/main.tex", main), app.file("paper/ch/one.tex", ""));
    let (notes, photo) = (app.file("paper/ch/notes.md", ""), app.file("my photo.png", "png"));
    drop(app.update(cx, |w, window, cx| w.open_folder(root.clone(), window, cx)));
    app.open(cx, &[&main]);
    app.open(cx, &[&one]);
    let paste = |cx: &mut TestAppContext, item: ClipboardItem| {
        cx.write_to_clipboard(item);
        app.update(cx, |w, window, cx| {
            let editor = w.active().unwrap().read(cx).editor.clone();
            editor.focus_handle(cx).focus(window, cx);
        });
        app.act(cx, gpui_kit::component::input::Paste);
        settle(cx);
    };
    let shot = || ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Bmp, bitmap()));

    // Screenshot: saved by date and time, with the path relative to the main file, converted to a format LaTeX can use
    paste(cx, shot());
    let text = app.text(cx);
    let path = text.split("\\linewidth]{").nth(1).unwrap().split('}').next().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    assert!(matches!(parts[..], ["assets", "pics", day, time] if day.len() == 8 && time.len() == 10), "{text}");
    assert!(std::fs::read(root.join(path)).unwrap().starts_with(b"\x89PNG"));
    assert!(text.starts_with("\\begin{figure}") && app.dirty(cx), "{text}");
    app.type_text(cx, "caption");
    assert!(app.text(cx).contains("\\caption{caption}"), "光标在说明里");

    // A file with a name: copied next to the document; paths in Markdown are relative to the document itself
    app.open(cx, &[&notes]);
    paste(cx, ClipboardItem::new_string("words".into()));
    assert_eq!(app.text(cx), "words", "文字照常粘贴");
    let copied = |path: &Path| ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(vec![path.to_owned()].into()))],
    };
    paste(cx, copied(&photo));
    let text = app.text(cx);
    let copy = text.strip_prefix("words![](").and_then(|rest| rest.strip_suffix(')')).unwrap();
    assert!(copy.starts_with("assets/pics/") && copy.ends_with("/my-photo.png"), "{text}");
    assert!(root.join("ch").join(copy).exists() && photo.exists());
    app.act(cx, gpui_kit::component::input::SelectAll);
    paste(cx, copied(&root.join(path)));
    assert_eq!(app.text(cx), format!("![](../{path})"), "项目里的不再复制，选中的被换掉");

    // A new file has no location yet
    app.act(cx, NewFile);
    let before = app.text(cx);
    paste(cx, shot());
    assert_eq!(app.text(cx), before);
}

#[gpui_kit::test]
async fn shows_the_contents_of_a_pdf(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    let source = "\\documentclass{article}\\usepackage{hyperref}\\begin{document}\n\\section{One}a\\newpage\\subsection{Two}b\\newpage c\\newpage d\n\\end{document}";
    let path = app.file("a.tex", source);
    for _ in 0..2 {
        let made = std::process::Command::new("lualatex")
            .args(["-interaction=batchmode", "a.tex"])
            .current_dir(app.dir.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
    }
    app.open(cx, &[&path.with_extension("pdf")]);
    settle(cx);
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    let titles = |cx: &mut TestAppContext| {
        pdf.read_with(cx, |pdf, _| pdf.outline().iter().map(|e| e.title.clone()).collect::<Vec<_>>())
    };
    // On a busy machine, reading the file takes a while
    let begun = std::time::Instant::now();
    while titles(cx).is_empty() && begun.elapsed() < Duration::from_secs(20) {
        settle(cx);
    }
    let titles = titles(cx);
    assert_eq!(titles, ["One", "Two"]);
    pdf.update(cx, |pdf, cx| pdf.toggle_outline(cx));
    cx.run_until_parked();
    let before = pdf.read_with(cx, |pdf, _| pdf.place());
    pdf.update(cx, |pdf, cx| pdf.go_to_entry(1, cx));
    cx.run_until_parked();
    let place = |cx: &mut TestAppContext| pdf.read_with(cx, |pdf, _| pdf.place());
    assert!(place(cx) > before + 100., "滚到第二页");
    // Turning pages: first to the start, then page by page to the end
    let turn = |cx: &mut TestAppContext, forward| {
        pdf.update(cx, |pdf, cx| pdf.turn(forward, cx));
        cx.run_until_parked();
        place(cx)
    };
    while turn(cx, false) > 0. {}
    let places: Vec<_> = (0..5).map(|_| turn(cx, true)).collect();
    assert!(places[0] > 100. && places[0] < places[1] && places[1] < places[2], "{places:?}");
    assert_eq!(places[3], places[4], "到底了就不动");
}

fn has_q2() -> bool {
    let found =
        ["q2", "lualatex"].iter().all(|name| std::process::Command::new(name).arg("--version").output().is_ok());
    if !found {
        eprintln!("没有 q2 或 lualatex，跳过");
    }
    found
}

fn select(app: &App0, cx: &mut TestAppContext, range: std::ops::Range<usize>) {
    let tab = app.active(cx);
    app.update(cx, |_, _, cx| tab.update(cx, |tab, cx| tab.editor.update(cx, |e, cx| e.set_selected_range(range, cx))));
}

async fn wait_for_build(app: &App0, cx: &mut TestAppContext) {
    let done = app.workspace.update(cx, |w, _| w.wait_for_build());
    done.await;
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn quarto_pdfs_sync_with_the_source(cx: &mut TestAppContext) {
    if !has_q2() {
        return;
    }
    let app = App0::new(cx);
    let text =
        "---\ntitle: T\n---\n\nFirst words.\n\n$$\nx^2\n$$ {#eq-a}\n\n{{< include sub/_in.qmd >}}\n\nSee @eq-a.\n";
    let doc = app.file("a.qmd", text);
    std::fs::create_dir(app.dir.path().join("sub")).unwrap();
    let part = app.file("sub/_in.qmd", "Something else.\n\nIncluded sentence.\n");
    app.open(cx, &[&doc]);
    app.act(cx, BuildPdf);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    wait_for_build(&app, cx).await;
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs().first().cloned()).expect("打开 PDF");
    cx.executor().timer(Duration::from_secs(1)).await;
    cx.run_until_parked();
    assert!(!app.dir.path().join("a.tex").exists());
    // Source → PDF
    let marks = |cx: &mut TestAppContext| pdf.read_with(cx, |p, _| p.marks().to_vec());
    let at = text.find("First").unwrap();
    select(&app, cx, at..at + 5);
    let first = marks(cx);
    assert_eq!(first.len(), 1);
    // PDF → source
    let files: Vec<_> = pdf.read_with(cx, |p, _| {
        p.sync().unwrap().within(first[0]).1.into_iter().map(|(p, l)| (p.to_owned(), l)).collect()
    });
    assert_eq!(files, [(doc.clone(), vec![5])]);
    pdf.update(cx, |_, cx| cx.emit(overglyph::preview::PdfEvent::Selected(files)));
    cx.run_until_parked();
    assert_eq!(app.active(cx).read_with(cx, |t, _| t.marks()), [4]);
    // Included files have their own lines
    let spot = pdf.read_with(cx, |p, _| p.sync().unwrap().lines(&part, 3..=3))[0];
    let from = pdf.read_with(cx, |p, _| {
        p.sync().unwrap().at(spot.page, spot.x + 1., spot.y + 1.).map(|(file, line)| (file.to_owned(), line))
    });
    assert_eq!(from, Some((part, 3)));
    // Select somewhere else in the body, and the mark that came from the PDF is outdated
    select(&app, cx, 0..2);
    assert!(app.active(cx).read_with(cx, |t, _| t.marks()).is_empty());
    // With the PDF open, saving updates the PDF, not the web page
    select(&app, cx, 0..0);
    select(&app, cx, at..at);
    app.type_text(cx, "New ");
    app.act(cx, Save);
    wait_for_build(&app, cx).await;
    assert!(!app.dir.path().join("a.html").exists());

    // A handwritten file with the same name must not be overwritten
    let tex = app.file("a.tex", "mine");
    app.act(cx, BuildPdf);
    wait_for_build(&app, cx).await;
    assert_eq!(std::fs::read_to_string(tex).unwrap(), "mine");
}

#[gpui_kit::test]
async fn live_preview_follows_and_syncs(cx: &mut TestAppContext) {
    use overglyph::web::WebEvent;
    if !has_q2() {
        return;
    }
    let app = App0::new(cx);
    let text = "---\ntitle: T\nformat: pdf\n---\n\nFirst words.\n\nSecond words.\n\n{{< include _part.qmd >}}\n";
    let doc = app.file("a.qmd", text);
    let part = app.file("_part.qmd", "Part one.\n\nPart two.\n");
    app.open(cx, &[&doc]);
    app.act(cx, ToggleLive);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    let live = |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, _| w.live().map(str::to_owned));
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
        if live(cx).is_none_or(|url| !url.is_empty()) {
            break;
        }
    }
    let url = live(cx).expect("还在运行");
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let web = app.workspace.read_with(cx, |w, _| w.web().cloned()).expect("打开网页面板");
    assert_eq!(web.read_with(cx, |w, _| w.url().to_owned()), url);

    // Web page → source
    let say = |cx: &mut TestAppContext, event: WebEvent| {
        web.update(cx, |_, cx| cx.emit(event));
        cx.run_until_parked();
    };
    let marks = |cx: &mut TestAppContext| app.active(cx).read_with(cx, |t, _| t.marks());
    say(cx, WebEvent::Selected(vec![(0, 6..=8)]));
    assert_eq!(marks(cx), [5, 6, 7]);
    say(cx, WebEvent::Selected(vec![]));
    assert!(marks(cx).is_empty());
    say(cx, WebEvent::Jump(0, 8));
    let line = app.active(cx).read_with(cx, |t, cx| t.editor.read(cx).cursor_position().line);
    assert_eq!(line, 7);

    // The same for included files, which have other numbers on the page
    say(cx, WebEvent::Jump(18, 3));
    assert_eq!(app.active(cx).read_with(cx, |t, _| t.path.clone()), Some(doc.clone()), "还不认识");
    let sample = foliosync::quarto::parts::Sample { part: 18, from: 3, to: 3, text: "Part two.".into() };
    say(cx, WebEvent::Parts(vec![sample]));
    settle(cx);
    // While it isn't open, the line that includes it stands for it
    say(cx, WebEvent::Selected(vec![(0, 8..=8), (18, 3..=3)]));
    assert_eq!(marks(cx), [7, 9]);
    say(cx, WebEvent::Jump(18, 3));
    settle(cx);
    let at = app.active(cx).read_with(cx, |t, cx| (t.path.clone(), t.editor.read(cx).cursor_position().line));
    assert_eq!(at, (Some(part), 2));
    say(cx, WebEvent::Selected(vec![(18, 3..=3)]));
    assert_eq!(marks(cx), [2]);
    assert_eq!(live(cx), Some(url.clone()), "不换成引入的文件");

    // Closing the panel also ends the preview
    app.act(cx, ToggleWeb);
    assert_eq!(live(cx), None);
    let port = url["http://".len()..].split('/').next().unwrap().to_owned();
    let gone = (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        std::net::TcpStream::connect(&port).is_err()
    });
    assert!(gone, "程序还在运行");

    // Already trusted, so it doesn't ask again
    app.act(cx, ToggleLive);
    assert!(live(cx).is_some());
}

#[gpui_kit::test]
async fn previews_stay_apart_and_follow(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    let text = |n: &str| format!("\\documentclass{{article}}\n\\begin{{document}}\n{n}\n\\end{{document}}\n");
    let papers = ["a", "b"].map(|n| {
        std::fs::create_dir(app.dir.path().join(n)).unwrap();
        app.file(&format!("{n}/{n}.tex"), &text(n))
    });
    app.open(cx, &[app.dir.path(), &papers[0], &papers[1]]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    wait_for_build(&app, cx).await;
    app.open(cx, &[&papers[0]]);
    app.act(cx, Build);
    wait_for_build(&app, cx).await;
    assert_eq!(app.groups(cx), [2, 2]);

    // The panel shown in each group
    let shown = |cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| {
            w.dock().read(cx).groups(cx).iter().map(|group| group.shown.unwrap()).collect::<Vec<_>>()
        })
    };
    let pdf = |cx: &mut TestAppContext, name: &str| {
        app.workspace.read_with(cx, |w, cx| {
            let found = w.pdfs().iter().find(|p| p.read(cx).path().ends_with(format!("{name}/out/{name}.pdf")));
            found.map(|p| p.entity_id())
        })
    };
    let (a, b) = (pdf(cx, "a").unwrap(), pdf(cx, "b").unwrap());
    assert_eq!(shown(cx)[1], a);
    app.open(cx, &[&papers[1]]);
    assert_eq!(shown(cx)[1], b, "换文件，预览跟着换");
    app.act(cx, CloseTab);
    assert_eq!(shown(cx)[1], a, "关掉一个，预览跟到接着看的那个");
    app.type_text(cx, "%");
    assert!(app.text(cx).starts_with('%'), "焦点也在那里");
    app.act(cx, gpui_kit::component::input::Undo);
    app.open(cx, &[&papers[1], &papers[0]]);
    assert_eq!(shown(cx)[1], a);

    // Dropping it on a tab or on the content of the other area does nothing
    let source = app.active(cx).entity_id();
    for (from, onto) in [(a, source), (source, a)] {
        for below in [0., 200.] {
            app.drag(cx, from, onto, below);
            assert_eq!(app.groups(cx), [2, 2]);
            assert_eq!(shown(cx), [source, a]);
        }
    }

    // Inside the preview area it can be split off and dragged back
    app.update(cx, |w, _, cx| w.dock().clone().update(cx, |dock, cx| dock.split(a, Beside::Below, cx)));
    assert_eq!(app.groups(cx), [2, 1, 1]);
    app.drag(cx, a, b, 0.);
    assert_eq!(app.groups(cx), [2, 2]);
    assert_eq!(shown(cx), [source, a]);

    // The two files share the quick preview, so switching back still shows the PDF viewed last
    let choose = |cx: &mut TestAppContext, panel: PanelId| {
        app.update(cx, |w, _, cx| w.dock().clone().update(cx, |dock, cx| dock.select(panel, cx)));
    };
    app.act(cx, ToggleMarkdown);
    app.open(cx, &[&papers[0]]);
    choose(cx, a);
    app.open(cx, &[&papers[1]]);
    app.open(cx, &[&papers[0]]);
    assert_eq!(shown(cx)[1], a);
    app.act(cx, ToggleMarkdown);

    // For a closed preview, switching back to that file reopens it from the existing build
    app.open(cx, &[&papers[1]]);
    app.update(cx, |w, _, cx| {
        let view = w.pdfs().iter().find(|p| p.entity_id() == a).unwrap().clone();
        w.dock().clone().update(cx, |dock, cx| dock.remove(view.entity_id(), cx));
    });
    app.open(cx, &[&papers[0]]);
    cx.executor().timer(Duration::from_millis(500)).await;
    cx.run_until_parked();
    let again = pdf(cx, "a").expect("不用重新编译");
    assert_eq!(shown(cx)[1], again);
    assert_eq!(app.groups(cx), [2, 2]);
}

/// After opening a file, waits until it has looked for results rendered earlier.
async fn look(cx: &mut TestAppContext) {
    cx.executor().timer(Duration::from_millis(500)).await;
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn shows_what_was_rendered_before(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let pdf = |app: &App0, cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| w.pdfs().iter().map(|p| p.read(cx).path().to_owned()).collect::<Vec<_>>())
    };
    let page = |app: &App0, cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| w.web().and_then(|web| web.read(cx).file()))
    };
    let shown = |app: &App0, cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| {
            let groups = w.dock().read(cx).groups(cx);
            groups.last().and_then(|group| group.shown).unwrap()
        })
    };
    let web = |app: &App0, cx: &mut TestAppContext| app.workspace.read_with(cx, |w, _| w.web().unwrap().entity_id());

    // LaTeX: opens directly, even though it was never built here and the preview area is closed
    let tex = app.file("t.tex", "\\documentclass{article}\n\\begin{document}\na\n\\end{document}\n");
    let plain = app.file("plain.tex", "\\documentclass{article}\n\\begin{document}\nb\n\\end{document}\n");
    let built = app.file("t.pdf", "not really");
    app.open(cx, &[&plain]);
    look(cx).await;
    assert_eq!(app.groups(cx), [1], "没有渲染过的不打开");
    app.open(cx, &[&tex]);
    look(cx).await;
    assert_eq!(pdf(&app, cx), [built]);
    assert_eq!(app.groups(cx), [2, 1]);
    app.type_text(cx, "%");
    assert!(app.text(cx).starts_with('%'), "焦点还在正文");
    app.act(cx, gpui_kit::component::input::Undo);

    // Once the user has closed it, switching back and forth doesn't bring it up again
    let view = app.workspace.read_with(cx, |w, _| w.pdfs()[0].entity_id());
    app.update(cx, |w, _, cx| w.dock().clone().update(cx, |dock, cx| dock.remove(view, cx)));
    app.open(cx, &[&plain]);
    app.open(cx, &[&tex]);
    look(cx).await;
    assert_eq!(app.groups(cx), [2]);

    // The web page is shown only after it is trusted; the quick preview moves behind it
    let one = app.file("one.qmd", "# One\n");
    let two = app.file("two.md", "# Two\n");
    let pages = ["one.html", "two.html"].map(|name| app.file(name, "<p>x</p>"));
    app.open(cx, &[&one]);
    look(cx).await;
    assert_eq!(page(&app, cx), None);
    app.act(cx, CloseTab);
    let folder = app.dir.path().to_owned();
    cx.update(|cx| cx.global_mut::<overglyph::session::Session>().trust(&folder).unwrap());
    app.open(cx, &[&one]);
    look(cx).await;
    assert_eq!(page(&app, cx), Some(pages[0].clone()));
    assert_eq!(shown(&app, cx), web(&app, cx));
    app.open(cx, &[&two]);
    look(cx).await;
    assert_eq!(page(&app, cx), Some(pages[1].clone()));
    // Switching back still shows its own page
    app.open(cx, &[&one]);
    look(cx).await;
    assert_eq!(page(&app, cx), Some(pages[0].clone()));
    assert_eq!(shown(&app, cx), web(&app, cx));
}

#[gpui_kit::test]
async fn documents_can_have_their_own_window(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let paths = ["a", "b", "c"].map(|n| app.file(&format!("{n}.md"), &format!("{n}\nsecond\n")));
    app.open(cx, &[&paths[0], &paths[1]]);
    let b = app.active(cx).entity_id();
    let out = take_out(&app, cx, b);
    assert_eq!(app.groups(cx), [1, 1]);
    assert_eq!(app.active(cx).entity_id(), b, "拆出去的还是当前标签");

    // Typing works there, and so do commands
    cx.simulate_input(out, "x");
    cx.run_until_parked();
    assert_eq!(app.text(cx), "xb\nsecond\n");
    cx.dispatch_action(out, Save);
    cx.run_until_parked();
    assert_eq!(read(&paths[1]), "xb\nsecond\n");

    // A newly opened file goes to the main window; jumping to a file goes to the window it is already in
    app.open(cx, &[&paths[2]]);
    assert_eq!(app.groups(cx), [2, 1]);
    app.type_text(cx, "y");
    assert_eq!(app.text(cx), "yc\nsecond\n");
    app.update(cx, |w, window, cx| w.go_to(paths[1].clone(), Some(1), window, cx));
    cx.simulate_input(out, "z");
    cx.run_until_parked();
    assert_eq!(app.text(cx), "xb\nzsecond\n");
    assert_eq!(app.groups(cx), [2, 1]);

    // Closing the window: asks first about unsaved files
    let close = |cx: &mut TestAppContext| {
        app.workspace.update(cx, |w, cx| {
            let dock = w.dock().clone();
            let id = dock.read(cx).groups(cx).into_iter().find_map(|group| group.out).expect("有拆出来的窗口");
            let _ = out.update(cx, |_, window, cx| dock.update(cx, |dock, cx| dock.ask_close_out(id, window, cx)));
        });
        cx.run_until_parked();
    };
    close(cx);
    cx.simulate_prompt_answer(t(Msg::PromptCancel));
    cx.run_until_parked();
    assert_eq!(app.groups(cx), [2, 1]);
    close(cx);
    cx.simulate_prompt_answer(t(Msg::PromptSave));
    cx.run_until_parked();
    assert_eq!(read(&paths[1]), "xb\nzsecond\n");
    assert_eq!(app.names(cx), ["a.md", "c.md"]);
    assert_eq!(cx.windows().len(), 1, "空的窗口自己关掉");

    // Pull all of them out and put them back; even after the main window was empty they return to their place
    let ids = app.workspace.read_with(cx, |w, _| w.tabs().iter().map(|tab| tab.entity_id()).collect::<Vec<_>>());
    for id in &ids {
        take_out(&app, cx, *id);
    }
    assert_eq!(app.groups(cx), [1, 1]);
    assert_eq!(cx.windows().len(), 3);
    for _ in &ids {
        app.update(cx, |w, _, cx| {
            w.dock().clone().update(cx, |dock, cx| {
                let out = dock.groups(cx).into_iter().find_map(|group| group.out).unwrap();
                dock.bring_back(out, cx);
            });
        });
    }
    assert_eq!(app.groups(cx), [2]);
    assert_eq!(cx.windows().len(), 1);

    // When the main window closes, the pulled-out ones close too
    take_out(&app, cx, ids[0]);
    app.act(cx, Save);
    app.update(cx, |w, window, cx| w.close_window(window, cx)).detach();
    let App0 { workspace, .. } = app;
    drop(workspace);
    if cx.has_pending_prompt() {
        cx.simulate_prompt_answer(t(Msg::PromptDiscard));
    }
    cx.run_until_parked();
    cx.update(|_| {});
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui_kit::test]
async fn previews_can_have_their_own_window(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    let text = |n: &str| format!("\\documentclass{{article}}\n\\begin{{document}}\n{n}\n\\end{{document}}\n");
    let papers = ["a", "b"].map(|n| app.file(&format!("{n}.tex"), &text(n)));
    app.open(cx, &[app.dir.path(), &papers[0], &papers[1]]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    wait_for_build(&app, cx).await;
    let b = app.workspace.read_with(cx, |w, _| w.pdfs()[0].entity_id());
    let out = take_out(&app, cx, b);

    // Building again still updates in that window; another file's preview opens in the main window
    app.act(cx, Build);
    wait_for_build(&app, cx).await;
    assert_eq!(app.workspace.read_with(cx, |w, _| w.pdfs().len()), 1);
    assert_eq!(place(&app, cx, b), out);
    app.open(cx, &[&papers[0]]);
    app.act(cx, Build);
    wait_for_build(&app, cx).await;
    assert_eq!(app.groups(cx), [2, 1, 1]);

    // Double-clicking there jumps to the body, with the focus in the body in the main window
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    pdf.update(cx, |_, cx| cx.emit(overglyph::preview::PdfEvent::Jump(papers[1].clone(), 3)));
    cx.run_until_parked();
    app.type_text(cx, "%");
    assert!(app.text(cx).contains("\n%b\n"), "{}", app.text(cx));
    app.act(cx, Save);

    // After that window is closed, building again opens it in the main window
    app.workspace.update(cx, |w, cx| {
        let dock = w.dock().clone();
        let id = dock.read(cx).groups(cx).into_iter().find_map(|group| group.out).unwrap();
        let _ = out.update(cx, |_, window, cx| dock.update(cx, |dock, cx| dock.ask_close_out(id, window, cx)));
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(app.groups(cx), [2, 1]);
    app.act(cx, Build);
    wait_for_build(&app, cx).await;
    assert_eq!(app.groups(cx), [2, 2]);
}

/// Pulled-out windows are still there the next time the project is opened: tabs from the same window stay together in
/// the same place; a PDF is moved there only once it is shown.
#[gpui_kit::test]
async fn own_windows_come_back(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let Projects { a, b, .. } = app.projects();
    for name in ["one.md", "two.md", "three.md"] {
        std::fs::write(a.join(name), name).unwrap();
    }
    let pdf = a.join("main.pdf");
    std::fs::write(&pdf, "not really").unwrap();
    app.open(cx, &[&a, &a.join("one.md"), &a.join("two.md"), &a.join("three.md"), &pdf]);
    let ids = app.workspace.read_with(cx, |w, _| w.tabs().iter().map(|tab| tab.entity_id()).collect::<Vec<_>>());
    take_out(&app, cx, ids[0]);
    app.update(cx, |w, _, cx| {
        w.dock().clone().update(cx, |dock, cx| dock.move_after(ids[1], ids[0], cx));
    });
    app.update(cx, |w, _, cx| w.dock().clone().update(cx, |dock, cx| dock.select(ids[0], cx)));
    let shown_pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].entity_id());
    take_out(&app, cx, shown_pdf);
    assert_eq!(app.groups(cx), [1, 2, 1]);
    let places = |cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| {
            let dock = w.dock().read(cx);
            dock.groups(cx).into_iter().filter_map(|group| dock.out_place(group.out?, cx)).collect::<Vec<_>>()
        })
    };
    let before = places(cx);
    assert_eq!(before.len(), 2);

    // Switch to another project and they close; switch back and they are all there again
    app.open(cx, &[&b]);
    assert_eq!(cx.windows().len(), 1);
    app.open(cx, &[&a]);
    assert_eq!(app.names(cx), ["one.md", "two.md", "three.md"]);
    assert_eq!(app.groups(cx), [1, 2]);
    // Leaving again before the PDF was shown doesn't forget it
    app.open(cx, &[&b]);
    app.open(cx, &[&a]);
    app.open(cx, &[&pdf]);
    assert_eq!(app.groups(cx), [1, 2, 1]);
    assert_eq!(places(cx), before);
    let shown = app.workspace.read_with(cx, |w, cx| {
        let id = w.dock().read(cx).groups(cx)[1].shown;
        w.tabs().iter().find(|tab| Some(tab.entity_id()) == id).map(|tab| tab.read(cx).name().to_string())
    });
    assert_eq!(shown.as_deref(), Some("one.md"));

    // What the user put back into the main window is in the main window next time
    app.update(cx, |w, _, cx| {
        w.dock().clone().update(cx, |dock, cx| {
            let out = dock.groups(cx)[1].out.unwrap();
            dock.bring_back(out, cx);
        });
    });
    app.open(cx, &[&b]);
    app.open(cx, &[&a]);
    assert_eq!(app.groups(cx), [3]);

    // Remembered even when the app is closed right after pulling it out
    take_out_last(&app, cx);
    let saved = |cx: &mut TestAppContext| cx.update(|cx| cx.global::<Session>().project(&a).unwrap().outs.len());
    assert_eq!(saved(cx), 1, "PDF 的窗口");
    assert!(VisualTestContext::from_window(app.window, cx).simulate_close());
    assert_eq!(saved(cx), 2);
}

fn take_out_last(app: &App0, cx: &mut TestAppContext) {
    let id = app.workspace.read_with(cx, |w, _| w.tabs().last().unwrap().entity_id());
    take_out(app, cx, id);
}

/// Starts a real Python: runs code from the body, variables are kept, the cursor moves down, and the focus stays in the
/// body.
#[gpui_kit::test]
async fn runs_code_in_a_console(cx: &mut TestAppContext) {
    if usual_python().is_none() {
        return;
    }
    let app = App0::new(cx);
    let root = app.dir.path().join("项目");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("a.qmd");
    std::fs::write(&path, "正文\n\n```{python}\ndef f(a):\n    return a * 2\n\nx = 20 + 1\nprint(f(x))\n```\n")
        .unwrap();
    cx.update(|cx| cx.global_mut::<Session>().trust(&root)).unwrap();
    app.open(cx, &[&root, &path]);
    app.act(cx, RunCode);
    assert_eq!(app.workspace.read_with(cx, |w, _| w.consoles().len()), 0, "光标在正文里，没有可以运行的");

    let editor = app.active(cx).read_with(cx, |tab, _| tab.editor.clone());
    let line = |cx: &mut TestAppContext| editor.read_with(cx, |e, _| e.cursor_position().line);
    let window = app.window;
    cx.update_window(window, |_, window, cx| {
        editor.update(cx, |e, cx| e.set_cursor_position(gpui_kit::component::input::Position::new(4, 0), window, cx));
    })
    .unwrap();
    for next in [6, 7, 7] {
        app.act(cx, RunCode);
        assert_eq!(line(cx), next);
    }
    let shown = |cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| w.consoles().first().map(|c| c.read(cx).text())).unwrap_or_default()
    };
    let end = std::time::Instant::now() + Duration::from_secs(40);
    while !shown(cx).lines().any(|line| line.trim() == "42") {
        assert!(std::time::Instant::now() < end, "没有等到结果：\n{}", shown(cx));
        std::thread::sleep(Duration::from_millis(50));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.update_window(window, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
    }
    let console = app.workspace.read_with(cx, |w, _| w.consoles()[0].clone());
    assert_eq!(app.workspace.read_with(cx, |w, _| w.consoles().len()), 1, "几段代码用同一个控制台");
    let focused = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| console.focus_handle(cx).is_focused(window)).unwrap()
    };
    assert!(!focused(cx));

    // Switch to the terminal: typing goes to the terminal, and so do shortcuts; press again to return to the body
    app.act(cx, ShowTerminal);
    assert!(focused(cx));
    let before = app.text(cx);
    cx.simulate_keystrokes(window, "q q ctrl-w");
    cx.run_until_parked();
    assert_eq!(app.text(cx), before);
    assert_eq!(app.names(cx).len(), 1, "Ctrl+W 不关正文的标签");
    app.act(cx, ShowTerminal);
    assert!(!focused(cx));
    let open =
        |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, cx| w.dock().read(cx).is_open(Edge::Bottom, cx));
    assert!(!open(cx));

    // The problems panel and the terminal share a place; each shortcut shows its own
    app.act(cx, ToggleProblems);
    let problems = app.workspace.read_with(cx, |w, _| w.problems().entity_id());
    let id = console.entity_id();
    let front = |cx: &mut TestAppContext, id| app.workspace.read_with(cx, |w, cx| w.dock().read(cx).is_shown(id, cx));
    assert!(front(cx, problems) && !front(cx, id));
    app.act(cx, ShowTerminal);
    assert!(front(cx, id));
    app.act(cx, ToggleProblems);
    assert!(front(cx, problems) && open(cx));
    app.act(cx, ToggleProblems);
    assert!(!open(cx));
}

/// A plot drawn in the console is shown in the preview area without taking the focus; further plots are added after it,
/// and a changed one replaces the original.
#[gpui_kit::test]
async fn shows_plots_beside_the_text(cx: &mut TestAppContext) {
    use overglyph::console::ConsoleEvent;
    use overglyph_terminal::plots::Plot;

    let app = App0::new(cx);
    let root = app.dir.path().join("项目");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("a.py");
    std::fs::write(&path, "x = 1\n").unwrap();
    cx.update(|cx| cx.global_mut::<Session>().trust(&root)).unwrap();
    app.open(cx, &[&root, &path]);
    app.act(cx, NewShell);
    let end = std::time::Instant::now() + Duration::from_secs(40);
    let until = |cx: &mut TestAppContext, what: &str, done: &dyn Fn(&mut TestAppContext) -> bool| {
        while !done(cx) {
            assert!(std::time::Instant::now() < end, "没有等到：{what}");
            std::thread::sleep(Duration::from_millis(20));
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.update_window(app.window, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    };
    until(cx, "终端", &|cx| app.workspace.read_with(cx, |w, _| !w.consoles().is_empty()));
    let console = app.workspace.read_with(cx, |w, _| w.consoles()[0].clone());
    app.act(cx, ShowTerminal);
    let draw = |cx: &mut TestAppContext, plots: &[(u32, u32, u32)]| {
        let plot = |&(number, width, height): &(u32, u32, u32)| {
            let mut png = std::io::Cursor::new(vec![]);
            image::RgbaImage::new(width, height).write_to(&mut png, image::ImageFormat::Png).unwrap();
            Plot { number, png: png.into_inner() }
        };
        let plots = plots.iter().map(plot).collect();
        console.update(cx, |_, cx| cx.emit(ConsoleEvent::Plotted(plots)));
        cx.run_until_parked();
    };
    let view = |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, _| w.plots().cloned());
    let position = |cx: &mut TestAppContext| view(cx).unwrap().read_with(cx, |v, _| v.position());
    let drawn = |cx: &mut TestAppContext| view(cx)?.read_with(cx, |v, _| v.drawn());

    assert!(view(cx).is_none());
    draw(cx, &[(1, 40, 20)]);
    assert_eq!(position(cx), (0, 1));
    until(cx, "小图按原来的大小", &|cx| drawn(cx) == Some((40, 20)));
    draw(cx, &[(2, 4000, 2000), (3, 60, 30)]);
    assert_eq!(position(cx), (2, 3));
    until(cx, "第三张", &|cx| drawn(cx) == Some((60, 30)));
    draw(cx, &[(2, 4000, 1000)]);
    assert_eq!(position(cx), (1, 3), "回到更新的那一张");
    until(cx, "大图缩小，比例不变", &|cx| drawn(cx).is_some_and(|(w, h)| w < 4000 && (w - h * 4).abs() <= 4));
    let id = view(cx).unwrap().entity_id();
    assert!(app.workspace.read_with(cx, |w, cx| w.dock().read(cx).is_shown(id, cx)));
    let focused = cx.update_window(app.window, |_, window, cx| view_focus(&app, window, cx)).unwrap();
    assert!(!focused, "焦点不动");
    // Copies the original picture, not the downscaled one
    view(cx).unwrap().update(cx, |view, cx| view.copy(cx));
    let copied = cx.read_from_clipboard().and_then(|item| match item.into_entries().next() {
        Some(ClipboardEntry::Image(image)) => image::load_from_memory(&image.bytes).ok(),
        _ => None,
    });
    assert_eq!(copied.map(|image| (image.width(), image.height())), Some((4000, 1000)));
}

fn view_focus(app: &App0, window: &Window, cx: &gpui_kit::App) -> bool {
    app.workspace.read(cx).plots().unwrap().focus_handle(cx).is_focused(window)
}

/// Large photos in the preview are downscaled before they are kept in memory; when the file changes, the new one is
/// shown.
#[gpui_kit::test]
async fn shows_photos_at_the_size_of_the_preview(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    let (path, photo) = (app.dir.path().join("a.md"), app.dir.path().join("照 片.jpg"));
    std::fs::write(&path, "# 图\n\n![说明](照%20片.jpg)\n").unwrap();
    image::RgbImage::new(3000, 1500).save(&photo).unwrap();
    app.open(cx, &[&path]);
    app.act(cx, ToggleMarkdown);
    let end = std::time::Instant::now() + Duration::from_secs(20);
    let until = |cx: &mut TestAppContext, what: &str, done: &dyn Fn((i32, i32)) -> bool| {
        loop {
            let view = app.workspace.read_with(cx, |w, _| w.markdown().cloned());
            let size = view.and_then(|v| v.read_with(cx, |v, cx| v.photos().read(cx).size(&photo)));
            if size.is_some_and(done) {
                return;
            }
            assert!(std::time::Instant::now() < end, "没有等到 {what}：{size:?}");
            std::thread::sleep(Duration::from_millis(20));
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.update_window(app.window, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    };
    until(cx, "缩小的照片", &|(w, h)| w % 256 == 0 && w < 2000 && w == h * 2);
    image::RgbImage::new(200, 50).save(&photo).unwrap();
    until(cx, "换过的照片", &|size| size == (200, 50));
}

/// The Python normally used on this machine.
fn usual_python() -> Option<PathBuf> {
    use overglyph_terminal::environment::{Chosen, Environment};
    let found = Environment::find(None, &Chosen::default(), &overglyph_terminal::program::Wanted::default());
    found.python.map(|python| python.path)
}

/// An environment created in the project is used; after `.overglyph.toml` is changed the chosen one is used, and an
/// open console says it needs a restart.
#[gpui_kit::test]
async fn follows_the_projects_environment(cx: &mut TestAppContext) {
    let Some(python) = usual_python() else { return };
    let app = App0::new(cx);
    let root = app.dir.path().join("项目 one");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("a.py");
    std::fs::write(&path, "import sys\nprint(sys.prefix)\n").unwrap();
    let make = |name: &str| {
        let made =
            std::process::Command::new(&python).args(["-m", "venv", "--without-pip"]).arg(root.join(name)).status();
        made.is_ok_and(|status| status.success())
    };
    if !make(".venv") || !make("other") {
        return;
    }
    cx.update(|cx| cx.global_mut::<Session>().trust(&root)).unwrap();
    app.open(cx, &[&root, &path]);
    let end = std::time::Instant::now() + Duration::from_secs(40);
    let until = |cx: &mut TestAppContext, what: &str, done: &dyn Fn(&mut TestAppContext) -> bool| {
        while !done(cx) {
            assert!(std::time::Instant::now() < end, "没有等到：{what}");
            std::thread::sleep(Duration::from_millis(50));
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.update_window(app.window, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
    };
    let used = |cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, _| w.environment().python.as_ref().map(|python| python.choice.clone()))
    };
    until(cx, "用 .venv", &|cx| used(cx).as_deref() == Some(".venv"));
    app.act(cx, RunAll);
    let shown = |cx: &mut TestAppContext| {
        app.workspace.read_with(cx, |w, cx| w.consoles().first().map(|c| c.read(cx).text())).unwrap_or_default()
    };
    until(cx, "运行的是 .venv", &|cx| shown(cx).lines().any(|line| line.trim_end().ends_with(".venv")));

    let stale = |cx: &mut TestAppContext| app.workspace.read_with(cx, |w, cx| w.consoles()[0].read(cx).stale());
    assert!(!stale(cx));
    let choose = |cx: &mut TestAppContext, text: &str| {
        std::fs::write(root.join(".overglyph.toml"), text).unwrap();
        app.act(cx, Save);
    };
    let edit = |cx: &mut TestAppContext| {
        let editor = app.active(cx).read_with(cx, |tab, _| tab.editor.clone());
        cx.update_window(app.window, |_, window, cx| editor.update(cx, |e, cx| e.insert("#", window, cx))).unwrap();
    };
    edit(cx);
    choose(cx, "python = \"other\"\n");
    until(cx, "换成 other", &|cx| used(cx).as_deref() == Some("other"));
    assert!(stale(cx), "运行着的不打断，但是要告诉用户");
    edit(cx);
    choose(cx, "python = \".venv\"\n");
    until(cx, "换回来", &|cx| used(cx).as_deref() == Some(".venv"));
    assert!(!stale(cx));
    edit(cx);
    choose(cx, "python = \"conda:没有这个\"\n");
    until(cx, "找不到时不用别的", &|cx| used(cx).is_none());
}

/// The PDF follows the editor even without saving; after saving there is no need to typeset again.
#[gpui_kit::test]
async fn builds_unsaved_text_after_a_pause(cx: &mut TestAppContext) {
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    std::fs::create_dir(app.dir.path().join("p")).unwrap();
    let main = app.file("p/main.tex", "\\documentclass{article}\n\\begin{document}\nOne.\n\\end{document}\n");
    app.open(cx, &[main.parent().unwrap(), &main]);
    app.act(cx, Build);
    cx.simulate_prompt_answer(t(Msg::PromptTrustOk));
    cx.run_until_parked();
    settle(cx);
    let pdf = app.workspace.read_with(cx, |w, _| w.pdfs()[0].clone());
    let old = read(&main);
    let editor = app.active(cx).read_with(cx, |t, _| t.editor.clone());
    let replace = |from: &str, to: &str, cx: &mut TestAppContext| {
        let at = app.text(cx).find(from).unwrap();
        editor.update(cx, |e, cx| e.set_selected_range(at..at + from.len(), cx));
        app.type_text(cx, to);
    };
    let state = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        settle(cx);
        let errors = app.workspace.read_with(cx, |w, cx| w.problems().read(cx).count(overglyph_tex::log::Level::Error));
        (errors, pdf.read_with(cx, |pdf, _| pdf.page_count()))
    };
    assert_eq!(state(cx), (0, 1));
    replace("One.", "One.\\newpage Two.", cx);
    assert_eq!(state(cx), (0, 2));
    assert!(app.dirty(cx) && read(&main) == old, "没有动文件");
    // Half-written: no error is reported, and the previous version stays on screen
    replace("Two.", "\\oops", cx);
    assert_eq!(state(cx), (0, 2));
    replace("\\oops", "Two.\\newpage Three.", cx);
    assert_eq!(state(cx), (0, 3));
    // The page count is unchanged, so one pass gets everything right and saving needs no further typesetting
    replace("Three.", "Three!", cx);
    assert_eq!(state(cx), (0, 3));
    let made = || std::fs::metadata(main.with_file_name("out").join("main.pdf")).unwrap().modified().unwrap();
    let before = made();
    app.act(cx, Save);
    cx.run_until_parked();
    assert_eq!(state(cx), (0, 3));
    assert_eq!((app.dirty(cx), made()), (false, before));

    // When turned off, wait for a save
    app.act(cx, BuildOnSave);
    replace("Three!", "Three.\\newpage Four.", cx);
    assert_eq!(state(cx), (0, 3));
}

/// Every page can be drawn, and there is only one settings page.
#[gpui_kit::test]
async fn shows_the_settings_page(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    app.act(cx, OpenSettings);
    let open = |cx: &mut TestAppContext| {
        cx.update_window(app.window, |_, window, cx| app.workspace.update(cx, |w, cx| w.check_tools(window, cx)))
            .unwrap()
    };
    let draw = |cx: &mut TestAppContext| {
        cx.update_window(app.window, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    };
    draw(cx);
    let tools = open(cx);
    draw(cx);
    assert_eq!(open(cx), tools, "已经打开的那个");
    settle(cx);
    draw(cx);
    cx.update_window(app.window, |_, window, cx| gpui_kit::component::WindowExt::close_dialog(window, cx)).unwrap();
    draw(cx);
}

/// Tool locations are recorded, and a chosen one is used.
#[gpui_kit::test]
async fn remembers_where_tools_are(cx: &mut TestAppContext) {
    use host::tools::{self, Tool};
    if !has_tex() {
        return;
    }
    let app = App0::new(cx);
    let view = cx
        .update_window(app.window, |_, window, cx| app.workspace.update(cx, |w, cx| w.check_tools(window, cx)))
        .unwrap();
    settle(cx);
    assert!(!view.read_with(cx, |view, _| view.checking()));
    let known = tools::known();
    let spot = &known.0[&Tool::Latexmk];
    assert!(spot.path.is_file() && !spot.version.is_empty() && !spot.chosen, "{spot:?}");
    // It can be drawn
    cx.update_window(app.window, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    let mut mine = spot.clone();
    mine.chosen = true;
    cx.update_window(app.window, |_, window, cx| {
        view.update(cx, |view, cx| view.chosen(Tool::Latexmk, mine.clone(), window, cx));
    })
    .unwrap();
    view.update(cx, |view, cx| view.check(cx));
    settle(cx);
    assert_eq!(tools::known().0[&Tool::Latexmk], mine, "指定的不换掉");
}

#[gpui_kit::test]
async fn goes_back_to_an_earlier_version(cx: &mut TestAppContext) {
    let app = App0::new(cx);
    app.act(cx, ToggleAutoSave);
    let dir = app.projects().a;
    let main = dir.join("main.tex");
    app.open(cx, &[&dir, &main]);
    settle(cx);
    app.git_do(cx, GitEvent::Init);
    git(&dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    sign(&dir, "甲");
    let first = app.text(cx);
    app.git_commit(cx, "第一次");
    app.type_text(cx, "% 新的\n");
    app.act(cx, Save);
    settle(cx);
    app.git_commit(cx, "第二次");
    let second = app.text(cx);

    app.act(cx, ShowHistory);
    settle(cx);
    let diff = app.workspace.read_with(cx, |w, _| w.diff().expect("打开了对比").clone());
    let versions = diff.read_with(cx, |diff, _| diff.history().unwrap().to_vec());
    assert_eq!(versions.iter().map(|v| &*v.subject).collect::<Vec<_>>(), ["第二次", "第一次"]);
    let rows = |cx: &mut TestAppContext| diff.read_with(cx, |diff, _| diff.rows().len());
    assert_eq!(rows(cx), 0);
    diff.update(cx, |_, cx| cx.emit(DiffEvent::Compare(versions[1].clone())));
    settle(cx);
    assert!(rows(cx) > 0);
    diff.update(cx, |_, cx| cx.emit(DiffEvent::Restore(versions[1].clone())));
    settle(cx);
    assert_eq!(app.text(cx), first);
    assert!(app.dirty(cx), "只改编辑器，不动磁盘");
    cx.simulate_keystrokes(app.window, "ctrl-z");
    cx.run_until_parked();
    assert_eq!(app.text(cx), second);

    // Branches: a file that only one of them has is closed when leaving it
    app.git_do(cx, GitEvent::NewBranch("draft".into()));
    let branch = |cx: &mut TestAppContext| app.git(cx).read_with(cx, |git, _| git.ready().unwrap().1.branch.clone());
    assert_eq!(branch(cx).as_deref(), Some("draft"));
    std::fs::write(dir.join("extra.tex"), "x\n").unwrap();
    app.open(cx, &[&dir.join("extra.tex")]);
    app.type_text(cx, "y");
    app.act(cx, Save);
    settle(cx);
    app.git_commit(cx, "第三次");
    let to = |name: &str| GitEvent::Switch(overglyph_git::Branch { name: name.into(), remote: false });
    app.git_do(cx, to("main"));
    assert_eq!((app.git_error(cx), branch(cx).as_deref()), (None, Some("main")));
    assert_eq!(app.names(cx), ["main.tex"]);
    assert!(!dir.join("extra.tex").exists());
    app.git_do(cx, to("nowhere"));
    assert!(app.git_error(cx).is_some() && branch(cx).as_deref() == Some("main"));
}

/// Finds a newer version, puts it in place, and closes the window to start it.
#[gpui_kit::test]
async fn updates_itself(cx: &mut TestAppContext) {
    use std::io::{BufRead as _, Write as _};

    use host::update::Source;
    use overglyph::workspace::update::{Step, Updater};

    let app = App0::new(cx);
    let name = if cfg!(windows) { "Overglyph.exe" } else { "Overglyph" };
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file(format!("Overglyph/{name}"), stored).unwrap();
    zip.write_all(b"new").unwrap();
    let zip = zip.finish().unwrap().into_inner();
    let sum = app.file("sum", "");
    std::fs::write(&sum, &zip).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let home = format!("http://{}", listener.local_addr().unwrap());
    let asset = serde_json::json!({"browser_download_url": format!("{home}/new.zip"), "size": zip.len(),
        "digest": format!("sha256:{}", host::update::sha256(&sum).unwrap())});
    let newest = serde_json::json!({"tag_name": "v99.0.0", "html_url": "", "assets": [asset]}).to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = std::io::BufReader::new(&stream).lines().map_while(Result::ok);
            let asked = lines.next().unwrap_or_default();
            lines.take_while(|line| !line.is_empty()).for_each(drop);
            let body = if asked.contains("new.zip") { &zip[..] } else { newest.as_bytes() };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
        }
    });
    let program = app.file(name, "old");
    let updater = cx.update(Updater::global);
    let source = Source { newest: format!("{home}/newest"), downloads: home.clone(), ending: "new.zip".into() };
    updater.update(cx, |updater, _| updater.use_source(source, program.clone()));
    let wait = |cx: &mut TestAppContext, done: fn(&Step) -> bool| {
        for _ in 0..50 {
            settle(cx);
            if updater.read_with(cx, |updater, _| done(updater.step())) {
                return;
            }
        }
        panic!("{:?}", updater.read_with(cx, |updater, _| updater.step().clone()));
    };
    app.act(cx, CheckUpdate);
    wait(cx, |step| matches!(step, Step::Found(release) if release.version == "99.0.0"));
    // Something is unsaved: cancelling keeps the window, and the new version waits for the next start
    app.act(cx, ToggleAutoSave);
    app.update(cx, |workspace, window, cx| {
        gpui_kit::component::WindowExt::close_all_dialogs(window, cx);
        workspace.focus_handle(cx).focus(window, cx);
    });
    app.act(cx, NewFile);
    app.type_text(cx, "x");
    updater.update(cx, |updater, cx| updater.install(cx));
    wait(cx, |step| matches!(step, Step::Ready(_)));
    assert_eq!(read(&program), "new");
    assert!(updater.read_with(cx, |updater, _| updater.restarts()));
    cx.simulate_prompt_answer(t(Msg::PromptCancel));
    settle(cx);
    assert!(!updater.read_with(cx, |updater, _| updater.restarts()) && !cx.windows().is_empty());
}
