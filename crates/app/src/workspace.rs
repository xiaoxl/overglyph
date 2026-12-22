//! 一个窗口：菜单栏、侧栏、标签区、状态栏，以及打开、保存、关闭的流程。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{
    DockArea, DockEvent, DockLayout, DockPlacement, DockSkin, InsertTarget, NodeId, PaneRef, PanelId, PanelStyle,
    panel_handle,
};
use gpui_kit::component::input::{Position, RopeExt as _};
use gpui_kit::component::menu::{AppMenuBar, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{
    ActiveTheme as _, Placement, Sizable as _, Theme, ThemeMode, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Lang, Msg, fill, t};
use serde_json::json;
use triscript_core::file::{self, Change, LoadError, Loaded};
use triscript_core::project::{self, Engine, Kind, Project};
use triscript_core::{folder, outline};
use triscript_tex::build::{self, Cancel, Failure, Output};
use triscript_tex::log::Level;
use triscript_tex::target;

use crate::actions::*;
use crate::editor::{Source, Tab, TabEvent};
use crate::preview::{PdfEvent, PdfView};
use crate::problems::{Problems, ProblemsEvent};
use crate::session::Session;
use crate::sidebar::{Files, FilesEvent, GoToLine, Outline, display_name};

/// 停止输入多久后更新大纲。
const OUTLINE_DELAY: Duration = Duration::from_millis(200);

/// 编译到了哪一步。
#[derive(Clone, Copy, PartialEq)]
enum BuildState {
    Idle,
    Running,
    Done,
    Failed,
}

/// 要记住的东西：打开着什么。
struct Memory {
    files: Vec<PathBuf>,
    folder: Option<PathBuf>,
    project: Option<Project>,
}

/// 一个窗口。
pub struct Workspace {
    focus: FocusHandle,
    dock: Entity<DockArea>,
    _skin: Rc<DockSkin>,
    menu_bar: Entity<AppMenuBar>,
    files: Entity<Files>,
    references: Entity<Files>,
    /// 用户指定的项目类型。
    kind: Option<Kind>,
    /// 检测到的项目类型。
    detected: Kind,
    engine: Option<Engine>,
    /// 上次编译的主文件。
    main: Option<PathBuf>,
    problems: Entity<Problems>,
    /// 打开着的 PDF。
    pdfs: Vec<Entity<PdfView>>,
    build: BuildState,
    /// 取消最近一次编译。
    cancel: Cancel,
    build_task: Task<()>,
    /// 上次按哪个标签的哪些行去 PDF 里找过。
    synced: Option<(EntityId, std::ops::RangeInclusive<usize>)>,
    outline: Entity<Outline>,
    tabs: Vec<Entity<Tab>>,
    active: Option<Entity<Tab>>,
    /// 每个标签上次在哪一组，用来发现用户把它拖到了别处。
    groups: HashMap<EntityId, NodeId>,
    /// “在旁边打开”用的标签：再打开别的就换掉它。
    side: Option<Entity<Tab>>,
    untitled: usize,
    /// 编译前正在保存所有文件，不要每存一个就编译一次。
    saving_all: bool,
    /// 正在问要不要保存，不要再问一遍。
    closing: bool,
    outline_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    /// 建一个空窗口的内容。
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (dock, skin) = DockSkin::dock_area("main", None, window, cx);
        skin.set_panel_style(PanelStyle::TabBar, cx);
        skin.set_toggle_button_visible(false, cx);
        let files = cx.new(|cx| Files::new(false, cx));
        let references = cx.new(|cx| Files::new(true, cx));
        let outline = cx.new(Outline::new);
        let problems = cx.new(Problems::new);
        let (files_panel, references_panel) = (panel_handle(files.clone()), panel_handle(references.clone()));
        let outline_panel = panel_handle(outline.clone());
        let layout = DockLayout::v_split()
            .child(DockLayout::tabs().panel_view(files_panel, cx).panel_view(references_panel, cx), None)
            .child(DockLayout::tabs().panel_view(outline_panel, cx), Some(px(280.)));
        dock.update(cx, |dock, cx| {
            dock.set_dock(DockPlacement::Left, layout, window, cx);
            dock.set_dock_size(DockPlacement::Left, px(230.), window, cx);
            let bottom = DockLayout::tabs().panel_view(panel_handle(problems.clone()), cx);
            dock.set_dock(DockPlacement::Bottom, bottom, window, cx);
            dock.set_dock_size(DockPlacement::Bottom, px(180.), window, cx);
            // 有问题时才打开
            if dock.is_dock_open(DockPlacement::Bottom) {
                dock.toggle_dock(DockPlacement::Bottom, window, cx);
            }
        });
        let subscriptions = vec![
            cx.subscribe_in(&files, window, Self::on_files),
            cx.subscribe_in(&references, window, Self::on_files),
            cx.subscribe_in(&problems, window, |this, _, ProblemsEvent::Open(path, line), window, cx| {
                this.go_to(path.clone(), line.map(|line| line - 1), window, cx);
            }),
            cx.subscribe_in(&outline, window, |this, _, GoToLine(line), window, cx| {
                if let Some(tab) = &this.active {
                    let editor = tab.read(cx).editor.clone();
                    editor.update(cx, |e, cx| e.set_cursor_position(Position::new(*line as u32, 0), window, cx));
                }
            }),
            cx.subscribe_in(&dock, window, |this, _, event, window, cx| {
                if matches!(event, DockEvent::LayoutChanged) {
                    this.follow_moved_tab(window, cx);
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.refresh_files(cx);
                    this.check_disk(window, cx);
                }
            }),
        ];
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.should_close(window, cx)).unwrap_or(true)
        });
        let this = (window.window_handle(), cx.weak_entity());
        cx.global_mut::<Session>().windows.push(this);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Workspace {
            focus,
            dock,
            _skin: skin,
            menu_bar: AppMenuBar::new(cx),
            files,
            references,
            kind: None,
            detected: Kind::Folder,
            engine: None,
            main: None,
            problems,
            pdfs: vec![],
            build: BuildState::Idle,
            cancel: Cancel::default(),
            build_task: Task::ready(()),
            synced: None,
            outline,
            tabs: vec![],
            active: None,
            groups: HashMap::new(),
            side: None,
            untitled: 0,
            saving_all: false,
            closing: false,
            outline_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// 打开着的标签。
    pub fn tabs(&self) -> &[Entity<Tab>] {
        &self.tabs
    }

    /// 当前标签。
    pub fn active(&self) -> Option<&Entity<Tab>> {
        self.active.as_ref()
    }

    /// 大纲面板。
    pub fn outline(&self) -> &Entity<Outline> {
        &self.outline
    }

    /// 文件树面板。
    pub fn files(&self) -> &Entity<Files> {
        &self.files
    }

    /// 参考面板。
    pub fn references(&self) -> &Entity<Files> {
        &self.references
    }

    /// 当前项目的文件夹。
    pub fn root<'a>(&self, cx: &'a App) -> Option<&'a Path> {
        self.files.read(cx).roots().first().map(PathBuf::as_path)
    }

    /// 当前项目的类型：用户指定的，或者检测到的。
    pub fn kind(&self) -> Kind {
        self.kind.unwrap_or(self.detected)
    }

    /// 标签区。
    pub fn dock(&self) -> &Entity<DockArea> {
        &self.dock
    }

    /// 重新读菜单内容。
    pub fn reload_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
        cx.notify();
    }

    /// 显示一条提示。
    pub fn notify_user(&self, kind: NotificationType, text: String, window: &mut Window, cx: &mut App) {
        window.push_notification(Notification::new().message(text).with_type(kind), cx);
    }

    // ---- 打开 ----

    /// 新建一个空文件。
    pub fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.untitled += 1;
        self.add_tab(Source::New(self.untitled), None, window, cx);
    }

    /// 恢复一份上次没保存的内容。
    pub fn restore(&mut self, draft: triscript_core::recovery::Draft, window: &mut Window, cx: &mut Context<Self>) {
        if draft.path.is_none() {
            self.untitled += 1;
        }
        self.add_tab(Source::Draft(draft, self.untitled), None, window, cx);
    }

    /// 打开一个项目，代替现在的。返回有没有打开；用户不想关掉没保存的文件时不打开。
    pub fn open_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let old = self.root(cx).map(Path::to_owned);
        if old.as_ref() == Some(&path) {
            return Task::ready(true);
        }
        let before = self.memory(cx);
        // 还没有项目时打开的文件留着
        let tabs = if old.is_some() { self.tabs.clone() } else { vec![] };
        let closed = if tabs.is_empty() { Task::ready(true) } else { self.close(tabs, window, cx) };
        cx.spawn_in(window, async move |this, cx| {
            if !closed.await {
                return false;
            }
            let files = this.update_in(cx, |this, window, cx| {
                // 关标签时会记成一个都没打开
                this.store(before, window, cx);
                this.enter(path, window, cx)
            });
            let Ok(files) = files else { return false };
            let files =
                cx.background_spawn(async move { files.into_iter().filter(|p| p.is_file()).collect::<Vec<_>>() }).await;
            let Ok(opened) = this.update_in(cx, |this, window, cx| this.open(files, false, window, cx)) else {
                return false;
            };
            opened.await;
            true
        })
    }

    /// 换成这个项目，返回它上次打开着的文件。
    fn enter(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Vec<PathBuf> {
        let project = cx.global::<Session>().project(&path).cloned().unwrap_or_else(|| Project::new(path.clone()));
        self.kind = project.kind;
        self.detected = Kind::Folder;
        self.engine = project.engine;
        self.main = project.main.clone();
        self.cancel.cancel();
        self.build = BuildState::Idle;
        self.problems.update(cx, |problems, cx| problems.set(vec![], None, cx));
        for pdf in std::mem::take(&mut self.pdfs) {
            self.dock.update(cx, |dock, cx| dock.remove_panel(pdf, window, cx));
        }
        self.files.update(cx, |files, cx| files.set_roots(vec![path.clone()], cx));
        self.references.update(cx, |files, cx| files.set_roots(project.references.clone(), cx));
        for tab in self.tabs.clone() {
            self.classify(&tab, cx);
        }
        self.detect(cx);
        let files = project.files.clone();
        let result = cx.global_mut::<Session>().remember_project(project, true);
        self.report_state(result, window, cx);
        self.refresh_menus(cx);
        files
    }

    /// 打开一些文件或文件夹。已经打开的文件只切过去；第一个文件夹是项目，其余的是参考。
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.open(paths, false, window, cx).detach();
    }

    /// `beside`：在旁边打开，当前标签不变。
    fn open(&mut self, paths: Vec<PathBuf>, beside: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let mut project = false;
            for path in paths {
                let work = cx.background_spawn(async move {
                    let path = std::path::absolute(&path).unwrap_or(path);
                    let loaded = (!path.is_dir() && !is_pdf(&path)).then(|| file::load(&path));
                    (path, loaded)
                });
                let (path, loaded) = work.await;
                let step = this.update_in(cx, |this, window, cx| match loaded {
                    Some(loaded) => {
                        this.opened(path, loaded, beside, window, cx);
                        Task::ready(true)
                    }
                    None if is_pdf(&path) => {
                        this.show_pdf(path, false, window, cx);
                        Task::ready(true)
                    }
                    None if project => {
                        this.add_references(vec![path], window, cx);
                        Task::ready(true)
                    }
                    None => {
                        project = true;
                        this.open_folder(path, window, cx)
                    }
                });
                let Ok(step) = step else { return };
                if !step.await {
                    return;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| this.remember(window, cx));
        })
    }

    fn opened(
        &mut self,
        path: PathBuf,
        result: Result<Loaded, LoadError>,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.find(&path, cx) {
            return if beside { self.show_beside(&tab, window, cx) } else { self.show(&tab, window, cx) };
        }
        // 参考文件只读，别的窗口里打开着也没关系
        if !self.is_reference(&path, cx) && focus_in_other_window(&path, window, cx) {
            return;
        }
        let name = display_name(&path);
        match result {
            Ok(loaded) => {
                if loaded.mixed_newlines {
                    let text = fill(t(Msg::NoticeMixedNewlines), &[("name", &name)]);
                    self.notify_user(NotificationType::Info, text, window, cx);
                }
                let source = Source::File(path, loaded);
                if beside {
                    self.open_beside(source, window, cx);
                } else {
                    self.add_tab(source, None, window, cx);
                }
            }
            Err(e) => {
                let error = match e {
                    LoadError::TooLarge => t(Msg::NoticeTooLarge).to_owned(),
                    LoadError::NotText => t(Msg::NoticeNotText).to_owned(),
                    LoadError::Io(e) => e.to_string(),
                };
                let text = fill(t(Msg::NoticeOpenFailed), &[("name", &name), ("error", &error)]);
                self.notify_user(NotificationType::Error, text, window, cx);
            }
        }
    }

    /// 这个文件所在的标签。
    pub fn find(&self, path: &Path, cx: &App) -> Option<Entity<Tab>> {
        let same = |other: &Path| {
            other == path || matches!((other.canonicalize(), path.canonicalize()), (Ok(a), Ok(b)) if a == b)
        };
        self.tabs.iter().find(|tab| tab.read(cx).path.as_deref().is_some_and(same)).cloned()
    }

    /// 打开文件并跳到一行（从 0 开始）。
    pub fn go_to(&mut self, path: PathBuf, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let opened = match self.find(&path, cx) {
            Some(tab) => {
                self.show(&tab, window, cx);
                Task::ready(())
            }
            None => self.open(vec![path.clone()], false, window, cx),
        };
        cx.spawn_in(window, async move |this, cx| {
            opened.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let (Some(tab), Some(line)) = (this.find(&path, cx), line) {
                    let editor = tab.read(cx).editor.clone();
                    editor.update(cx, |e, cx| e.set_cursor_position(Position::new(line as u32, 0), window, cx));
                }
            });
        })
        .detach();
    }

    /// 切到一个标签。
    pub fn show(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |dock, cx| dock.select_panel(PanelId::from(tab.entity_id()), window, cx));
        tab.focus_handle(cx).focus(window, cx);
        self.activate(tab.clone(), cx);
    }

    /// 建一个标签，放在 `after` 后面；没有给就放在当前标签后面。
    fn add_tab(
        &mut self,
        source: Source,
        after: Option<&Entity<Tab>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Tab> {
        let tab = cx.new(|cx| Tab::new(source, window, cx));
        self.classify(&tab, cx);
        self._subscriptions.push(cx.subscribe_in(&tab, window, |this, tab, event, window, cx| match event {
            TabEvent::Focused => this.activate(tab.clone(), cx),
            // 别的组里露出一个标签（例如拆分以后），不影响当前标签
            TabEvent::Shown => {
                let group = |tab| this.node_of(tab, cx);
                if this.active.as_ref().and_then(group).is_none_or(|node| group(tab) == Some(node)) {
                    this.activate(tab.clone(), cx);
                }
            }
            TabEvent::Changed => {
                if this.active.as_ref() == Some(tab) {
                    this.update_outline(OUTLINE_DELAY, cx);
                }
                cx.notify();
            }
            TabEvent::Close => this.close(vec![tab.clone()], window, cx).detach(),
            TabEvent::AllowEdit => this.allow_edit(tab, window, cx),
        }));
        // 状态栏的行列；光标闪烁也会触发，但那时窗口本来就要重画
        let editor = tab.read(cx).editor.clone();
        self._subscriptions.push(cx.observe(&editor, {
            let tab = tab.downgrade();
            move |this, _, cx| {
                if let Some(tab) = tab.upgrade().filter(|tab| this.active.as_ref() == Some(tab)) {
                    this.sync_selection(&tab, cx);
                }
                cx.notify();
            }
        }));

        let group = after.or(self.active.as_ref()).and_then(|tab| self.group_of(tab, cx));
        let id = PanelId::from(tab.entity_id());
        self.tabs.push(tab.clone());
        self.dock.update(cx, |dock, cx| {
            dock.add_panel_view(panel_handle(tab.clone()), DockPlacement::Center, None, window, cx);
            // 默认放进第一组；要放在当前标签的后面
            if let Some((node, _, at)) = group {
                let target = InsertTarget::Tabs { node, ix: Some(at + 1), activate: true };
                dock.move_panel(id, target, window, cx);
            }
        });
        self.show(&tab, window, cx);
        tab
    }

    // ---- 在旁边打开 ----

    fn node_of(&self, tab: &Entity<Tab>, cx: &App) -> Option<NodeId> {
        self.group_of(tab, cx).map(|(node, ..)| node)
    }

    /// 旁边那个标签；它已经关掉，或者和正在编辑的合到一组时没有。
    fn side(&self, cx: &App) -> Option<Entity<Tab>> {
        let side = self.side.as_ref().filter(|side| self.tabs.contains(side))?;
        let apart = self.active.as_ref().is_none_or(|a| a == side || self.node_of(a, cx) != self.node_of(side, cx));
        apart.then(|| side.clone())
    }

    fn open_beside(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let (writing, old) = (self.active.clone(), self.side(cx));
        let tab = self.add_tab(source, old.as_ref(), window, cx);
        if let Some(writing) = writing {
            self.place_beside(&tab, old, &writing, window, cx);
        }
    }

    /// 已经打开的标签改到旁边显示；本来就在另一组的，留在原处。
    fn show_beside(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(writing) = self.active.clone() else { return self.show(tab, window, cx) };
        if *tab == writing {
            // 这一组只有它自己时，已经没有别的可以并排看
            if self.group_of(tab, cx).is_some_and(|(_, panels, _)| panels.len() > 1) {
                self.split(Placement::Right, window, cx);
            }
        } else if self.node_of(tab, cx) != self.node_of(&writing, cx) {
            self.dock.update(cx, |dock, cx| dock.select_panel(PanelId::from(tab.entity_id()), window, cx));
        } else {
            let old = self.side(cx);
            self.place_beside(tab, old, &writing, window, cx);
        }
    }

    /// 把标签放到旁边，换掉那里原来的（改过的留着），再回到正在写的标签。
    fn place_beside(
        &mut self,
        tab: &Entity<Tab>,
        old: Option<Entity<Tab>>,
        writing: &Entity<Tab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = old.filter(|old| old != tab);
        let target = match old.as_ref().and_then(|old| self.group_of(old, cx)) {
            Some((node, _, at)) => Some(InsertTarget::Tabs { node, ix: Some(at + 1), activate: true }),
            // PDF 旁边已经有一栏了，不再多分一栏
            None => match self.pdf_group(writing, cx) {
                Some((node, n)) => Some(InsertTarget::Tabs { node, ix: Some(n), activate: true }),
                None => self.node_of(tab, cx).map(|node| InsertTarget::Split {
                    node,
                    placement: Placement::Right,
                    size: None,
                }),
            },
        };
        let moved = old.as_ref().is_none_or(|old| self.node_of(old, cx) != self.node_of(tab, cx));
        if let Some(target) = target.filter(|_| moved) {
            self.dock.update(cx, |dock, cx| dock.move_panel(PanelId::from(tab.entity_id()), target, window, cx));
        }
        self.side = Some(tab.clone());
        let old = old.filter(|old| !old.read(cx).dirty() && !old.read(cx).allowed);
        // 正在看的就是旁边那个：焦点跟到新的标签
        let stay = old.as_ref() != Some(writing) && self.node_of(tab, cx) != self.node_of(writing, cx);
        self.show(if stay { writing } else { tab }, window, cx);
        if let Some(old) = old {
            self.remove(&[old], window, cx);
        }
    }

    // ---- 项目和参考 ----

    fn on_files(&mut self, from: &Entity<Files>, event: &FilesEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FilesEvent::Open(path) => {
                // 旁边已经开着参考时，接着在那里看
                let beside = *from == self.references && self.side(cx).is_some();
                self.open(vec![path.clone()], beside, window, cx).detach();
            }
            FilesEvent::OpenBeside(path) => self.open(vec![path.clone()], true, window, cx).detach(),
            FilesEvent::CopyToProject(path) => self.copy_to_project(path.clone(), window, cx),
            FilesEvent::OpenAsProject(path) => {
                let path = path.clone();
                crate::open_window(cx, move |w, window, cx| w.open_paths(vec![path], window, cx));
            }
            FilesEvent::AskReference => self.ask_open(Ask::Reference, window, cx),
            FilesEvent::AddReferences(paths) => self.add_references(paths.clone(), window, cx),
            FilesEvent::RemoveReference(path) => {
                let roots = self.references.read(cx).roots().iter().filter(|r| *r != path).cloned().collect();
                self.references.update(cx, |files, cx| files.set_roots(roots, cx));
                self.remember(window, cx);
            }
        }
    }

    /// 把文件夹加进参考；混在里面的文件直接打开。
    pub fn add_references(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else {
            return self.notify_user(NotificationType::Info, t(Msg::NoticeNoProject).to_owned(), window, cx);
        };
        let mut roots = self.references.read(cx).roots().to_vec();
        let mut files = vec![];
        for path in paths {
            let path = std::path::absolute(&path).unwrap_or(path);
            if !path.is_dir() {
                files.push(path);
            } else if project::contains(&root, &path) {
                let text = fill(t(Msg::NoticeAlreadyInProject), &[("name", &display_name(&path))]);
                self.notify_user(NotificationType::Info, text, window, cx);
            } else if !roots.contains(&path) {
                roots.push(path);
            }
        }
        self.references.update(cx, |files, cx| files.set_roots(roots, cx));
        let panel = PanelId::from(self.references.entity_id());
        self.dock.update(cx, |dock, cx| dock.select_panel(panel, window, cx));
        self.remember(window, cx);
        if !files.is_empty() {
            self.open_paths(files, window, cx);
        }
    }

    fn copy_to_project(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else { return };
        let name = display_name(&path);
        let work = cx.background_spawn(async move { folder::copy_into(&path, &root) });
        cx.spawn_in(window, async move |this, cx| {
            let copied = work.await;
            let _ = this.update_in(cx, |this, window, cx| match copied {
                Ok(path) => {
                    this.refresh_files(cx);
                    this.open_paths(vec![path], window, cx);
                }
                Err(e) => {
                    let text = fill(t(Msg::NoticeCopyFailed), &[("name", &name), ("error", &e)]);
                    this.notify_user(NotificationType::Error, text, window, cx);
                }
            });
        })
        .detach();
    }

    /// 有项目时，项目以外的文件都是参考。
    fn is_reference(&self, path: &Path, cx: &App) -> bool {
        self.root(cx).is_some_and(|root| !project::contains(root, path))
    }

    fn classify(&self, tab: &Entity<Tab>, cx: &mut Context<Self>) {
        let reference = tab.read(cx).path.as_deref().is_some_and(|path| self.is_reference(path, cx));
        tab.update(cx, |tab, cx| tab.set_reference(reference, cx));
    }

    fn allow_edit(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        // 别的窗口里已经能改，就到那里去改，免得两边互相覆盖
        if tab.read(cx).path.clone().is_some_and(|path| focus_in_other_window(&path, window, cx)) {
            return;
        }
        tab.update(cx, |tab, cx| {
            tab.allowed = true;
            cx.notify();
        });
        self.show(tab, window, cx);
    }

    fn refresh_files(&mut self, cx: &mut Context<Self>) {
        self.files.update(cx, |files, cx| files.refresh(cx));
        self.references.update(cx, |files, cx| files.refresh(cx));
        self.detect(cx);
    }

    /// 重新看看是什么项目。
    fn detect(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else { return };
        let work = cx.background_spawn({
            let root = root.clone();
            async move { project::detect(&root) }
        });
        cx.spawn(async move |this, cx| {
            let kind = work.await;
            let _ = this.update(cx, |this, cx| {
                // 等的时候可能已经换了项目
                if this.root(cx) == Some(&root) && this.detected != kind {
                    this.detected = kind;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 指定项目类型；`None` 是自动检测。
    pub fn set_kind(&mut self, kind: Option<Kind>, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.remember(window, cx);
        cx.notify();
    }

    // ---- 编译 ----

    /// 编译。`asked` 是用户要的，不是保存时自动开始的。
    pub fn build(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let active =
            self.active.as_ref().and_then(|tab| tab.read(cx).path.clone()).filter(|_| !self.active_is_reference(cx));
        let (root, last, chosen, kind) =
            (self.root(cx).map(Path::to_owned), self.main.clone(), self.engine, self.kind());
        if kind != Kind::Latex && !active.as_deref().is_some_and(is_tex_source) {
            if asked {
                let msg = if kind == Kind::Quarto { Msg::NoticeNoQuarto } else { Msg::NoticeNoMain };
                self.notify_user(NotificationType::Info, t(msg).to_owned(), window, cx);
            }
            return;
        }
        // 正在编译的已经过时
        self.cancel.cancel();
        let cancel = Cancel::default();
        self.cancel = cancel.clone();
        let previous = std::mem::replace(&mut self.build_task, Task::ready(()));
        self.build_task = cx.spawn_in(window, async move |this, cx| {
            // 等它完全停下，两个 latexmk 不能同时写一个文件夹
            previous.await;
            if cancel.cancelled() {
                return;
            }
            if asked && !Self::save_all(&this, cx).await {
                return;
            }
            let found = cx.background_spawn({
                let root = root.clone();
                // 普通文件夹里只编译正在写的这个
                let search = root.clone().filter(|_| kind == Kind::Latex);
                async move { target::main_file(active.as_deref(), search.as_deref(), last.as_deref()) }
            });
            let Some(main) = found.await else {
                let _ = this.update_in(cx, |this, window, cx| {
                    if asked {
                        this.notify_user(NotificationType::Info, t(Msg::NoticeNoMain).to_owned(), window, cx);
                    }
                });
                return;
            };
            if !Self::ask_trust(&this, &main, root, asked, cx).await.unwrap_or(false) {
                return;
            }
            let started = this.update(cx, |this, cx| {
                this.main = Some(main.clone());
                this.build = BuildState::Running;
                cx.notify();
            });
            if started.is_err() {
                return;
            }
            let result = cx
                .background_spawn({
                    let cancel = cancel.clone();
                    async move { build::run(&main, target::engine(&main, chosen), &cancel) }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 已经有新的一次在等着，状态由它来改
                if !cancel.cancelled() {
                    this.built(result, window, cx);
                }
            });
        });
    }

    fn active_is_reference(&self, cx: &App) -> bool {
        self.active.as_ref().is_some_and(|tab| tab.read(cx).reference)
    }

    async fn save_all(this: &WeakEntity<Self>, cx: &mut AsyncWindowContext) -> bool {
        let tabs = this.update(cx, |this, cx| {
            this.saving_all = true;
            let unsaved = |tab: &&Entity<Tab>| tab.read(cx).dirty() && tab.read(cx).path.is_some();
            this.tabs.iter().filter(unsaved).cloned().collect::<Vec<_>>()
        });
        let mut all = true;
        for tab in tabs.unwrap_or_default() {
            all = match this.update_in(cx, |this, window, cx| this.save(tab, false, window, cx)) {
                Ok(saved) => saved.await,
                Err(_) => false,
            };
            if !all {
                break;
            }
        }
        this.update(cx, |this, _| this.saving_all = false).is_ok() && all
    }

    /// 能不能编译这个文件；没有信任过的，用户主动编译时才问。
    async fn ask_trust(
        this: &WeakEntity<Self>,
        main: &Path,
        root: Option<PathBuf>,
        asked: bool,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool> {
        let folder = root.filter(|root| project::contains(root, main));
        let folder = folder.or_else(|| main.parent().map(Path::to_owned)).unwrap_or_default();
        let answer = this.update_in(cx, |_, window, cx| {
            if cx.global::<Session>().trusts(main) {
                return Some(None);
            }
            asked.then(|| {
                Some(window.prompt(
                    PromptLevel::Warning,
                    &fill(t(Msg::PromptTrust), &[("name", &display_name(&folder))]),
                    Some(&fill(t(Msg::PromptTrustDetail), &[("path", &folder.display())])),
                    &[PromptButton::ok(t(Msg::PromptTrustOk)), PromptButton::cancel(t(Msg::PromptCancel))],
                    cx,
                ))
            })
        })?;
        match answer {
            None => Ok(false),
            Some(None) => Ok(true),
            Some(Some(answer)) => {
                if answer.await != Ok(0) {
                    return Ok(false);
                }
                this.update_in(cx, |this, window, cx| {
                    let result = cx.global_mut::<Session>().trust(&folder);
                    this.report_state(result, window, cx);
                })?;
                Ok(true)
            }
        }
    }

    fn built(&mut self, result: Result<Output, Failure>, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let output = match result {
            Ok(output) => output,
            Err(failure) => {
                self.build = BuildState::Failed;
                let text = match failure {
                    Failure::NoLatexmk => t(Msg::NoticeNoLatexmk).to_owned(),
                    Failure::NoPerl => t(Msg::NoticeNoPerl).to_owned(),
                    Failure::Cancelled => return self.build = BuildState::Idle,
                    Failure::Io(e) => fill(t(Msg::NoticeBuildError), &[("error", &e)]),
                };
                return self.notify_user(NotificationType::Error, text, window, cx);
            }
        };
        self.build = if output.ok { BuildState::Done } else { BuildState::Failed };
        let failed = output.problems.iter().any(|p| p.level == Level::Error);
        self.problems.update(cx, |problems, cx| problems.set(output.problems, output.log, cx));
        // 出错时打开问题面板，改好了再收起来；只有警告时不打扰
        let open = self.dock.read(cx).is_dock_open(DockPlacement::Bottom);
        if failed != open {
            self.toggle_problems(window, cx);
        }
        if let Some(pdf) = output.pdf {
            self.show_pdf(pdf, !output.ok, window, cx);
        }
        self.refresh_files(cx);
        self.remember(window, cx);
    }

    fn toggle_problems(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |dock, cx| dock.toggle_dock(DockPlacement::Bottom, window, cx));
    }

    fn cancel_build(&mut self, cx: &mut Context<Self>) {
        self.cancel.cancel();
        self.build = BuildState::Idle;
        cx.notify();
    }

    /// 编译完成并且显示出结果之前一直等着，给测试用。
    pub fn wait_for_build(&mut self) -> Task<()> {
        std::mem::replace(&mut self.build_task, Task::ready(()))
    }

    // ---- PDF ----

    /// 打开着的 PDF。
    pub fn pdfs(&self) -> &[Entity<PdfView>] {
        &self.pdfs
    }

    /// 问题面板。
    pub fn problems(&self) -> &Entity<Problems> {
        &self.problems
    }

    /// 显示 PDF；已经打开的重新读。放在正在写的文件旁边，不抢焦点。
    fn show_pdf(&mut self, path: PathBuf, outdated: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.synced = None;
        if let Some(pdf) = self.pdfs.iter().find(|pdf| pdf.read(cx).path() == path) {
            return pdf.update(cx, |pdf, cx| pdf.reload(outdated, cx));
        }
        let writing = self.active.clone();
        let beside = writing.as_ref().and_then(|writing| {
            let side = self.side(cx).filter(|side| side != writing).and_then(|side| self.group_of(&side, cx));
            side.map(|(node, panels, _)| (node, panels.len())).or_else(|| self.pdf_group(writing, cx))
        });
        let pdf = cx.new(|cx| PdfView::new(path, cx));
        self._subscriptions.push(cx.subscribe_in(&pdf, window, Self::on_pdf));
        self.pdfs.push(pdf.clone());
        let id = PanelId::from(pdf.entity_id());
        let group = writing.as_ref().and_then(|tab| self.node_of(tab, cx));
        self.dock.update(cx, |dock, cx| {
            dock.add_panel_view(panel_handle(pdf), DockPlacement::Center, None, window, cx);
            let target = match (beside, group) {
                (Some((node, n)), _) => InsertTarget::Tabs { node, ix: Some(n), activate: true },
                (None, Some(node)) => InsertTarget::Split { node, placement: Placement::Right, size: None },
                (None, None) => return,
            };
            dock.move_panel(id, target, window, cx);
        });
        if let Some(writing) = writing {
            self.show(&writing, window, cx);
        }
    }

    /// 不和 `writing` 在一起的 PDF 在哪一组，那一组有几个标签。
    fn pdf_group(&self, writing: &Entity<Tab>, cx: &App) -> Option<(NodeId, usize)> {
        let here = self.node_of(writing, cx);
        let groups = self.pdfs.iter().filter_map(|pdf| self.group_of_panel(PanelId::from(pdf.entity_id()), cx));
        groups.map(|(node, panels, _)| (node, panels.len())).find(|(node, _)| Some(*node) != here)
    }

    fn on_pdf(&mut self, pdf: &Entity<PdfView>, event: &PdfEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PdfEvent::Jump(path, line) => self.go_to(path.clone(), Some(line - 1), window, cx),
            PdfEvent::Selected(files) => {
                if cx.global::<Session>().sync || files.is_empty() {
                    self.mark_sources(files, window, cx);
                }
            }
            PdfEvent::Closed => self.pdfs.retain(|p| p != pdf),
        }
    }

    /// 在打开着的源码里标出这些行（从 1 开始）。
    fn mark_sources(&mut self, files: &[(PathBuf, Vec<usize>)], window: &mut Window, cx: &mut Context<Self>) {
        let mut marks: HashMap<EntityId, Vec<usize>> = HashMap::new();
        for (path, lines) in files {
            if let Some(tab) = self.find(path, cx) {
                marks.entry(tab.entity_id()).or_default().extend(lines.iter().map(|line| line - 1));
            }
        }
        for tab in self.tabs.clone() {
            let mut lines = marks.remove(&tab.entity_id()).unwrap_or_default();
            lines.sort_unstable();
            tab.update(cx, |tab, cx| tab.mark(lines, window, cx));
        }
    }

    /// 选中正文时，在 PDF 上标出对应的行。每次光标闪烁也会来，所以没有变化就马上返回。
    fn sync_selection(&mut self, tab: &Entity<Tab>, cx: &mut Context<Self>) {
        if self.pdfs.is_empty() || !cx.global::<Session>().sync {
            return;
        }
        let (editor, path) = (tab.read(cx).editor.read(cx), tab.read(cx).path.clone());
        let range = editor.selected_range();
        let selected = (!range.is_empty()).then(|| {
            let line = |at| editor.text().offset_to_position(at).line as usize + 1;
            // 选到下一行的开头，不算选中下一行
            let last = if editor.text().char_at(range.end - 1) == Some('\n') { range.end - 1 } else { range.end };
            (tab.entity_id(), line(range.start)..=line(last))
        });
        if selected == self.synced {
            return;
        }
        for pdf in self.pdfs.clone() {
            let marks = match (&selected, &path, pdf.read(cx).sync()) {
                (Some((_, lines)), Some(path), Some(sync)) => sync.lines(path, lines.clone()),
                _ => vec![],
            };
            pdf.update(cx, |pdf, cx| pdf.mark(marks, true, cx));
        }
        self.synced = selected;
    }

    /// 在 PDF 里找到光标所在的行。
    fn show_in_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone() else { return };
        let line = tab.read(cx).editor.read(cx).cursor_position().line as usize + 1;
        let path = tab.read(cx).path.clone();
        for pdf in self.pdfs.clone() {
            let spot = pdf.read(cx).sync().and_then(|sync| sync.nearest(path.as_deref()?, line));
            if let Some(spot) = spot {
                let id = PanelId::from(pdf.entity_id());
                // PDF 和正文在同一组时，切过去才看得到
                self.dock.update(cx, |dock, cx| dock.select_panel(id, window, cx));
                return pdf.update(cx, |pdf, cx| pdf.mark(vec![spot], true, cx));
            }
        }
        self.notify_user(NotificationType::Info, t(Msg::NoticeNotInPdf).to_owned(), window, cx);
    }

    fn toggle_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sync = !cx.global::<Session>().sync;
        cx.global_mut::<Session>().sync = sync;
        self.synced = None;
        if !sync {
            for pdf in &self.pdfs {
                pdf.update(cx, |pdf, cx| pdf.mark(vec![], false, cx));
            }
            self.mark_sources(&[], window, cx);
        }
        self.set_state("sync", json!(sync), window, cx);
    }

    fn toggle_auto_build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let auto = !cx.global::<Session>().auto_build;
        cx.global_mut::<Session>().auto_build = auto;
        self.set_state("auto_build", json!(auto), window, cx);
    }

    /// 标签所在的那一组：组的编号、组里的标签、它是第几个。
    fn group_of(&self, tab: &Entity<Tab>, cx: &App) -> Option<(NodeId, Vec<PanelId>, usize)> {
        self.group_of_panel(PanelId::from(tab.entity_id()), cx)
    }

    fn group_of_panel(&self, id: PanelId, cx: &App) -> Option<(NodeId, Vec<PanelId>, usize)> {
        let tree = self.dock.read(cx).layout(DockPlacement::Center)?;
        let node = tree.find_panel_node(id)?;
        match tree.find_node(node)?.kind() {
            PaneRef::Tabs { panels, .. } => Some((node, panels.to_vec(), panels.iter().position(|p| *p == id)?)),
            PaneRef::Split { .. } => None,
        }
    }

    /// 标签被拖到另一组以后，让它成为当前标签，可以接着编辑。
    fn follow_moved_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.tabs.iter().filter_map(|tab| Some((tab.entity_id(), self.group_of(tab, cx)?.0))).collect();
        let old = std::mem::replace(&mut self.groups, groups);
        let moved = |tab: &&Entity<Tab>| {
            let id = tab.entity_id();
            old.get(&id).is_some_and(|node| self.groups.get(&id).is_some_and(|now| now != node))
        };
        if let Some(tab) = self.tabs.iter().find(moved).cloned() {
            self.show(&tab, window, cx);
        }
    }

    fn activate(&mut self, tab: Entity<Tab>, cx: &mut Context<Self>) {
        if self.active.as_ref() != Some(&tab) && self.tabs.contains(&tab) {
            self.active = Some(tab);
            self.update_outline(Duration::ZERO, cx);
            cx.notify();
        }
    }

    fn update_outline(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone() else {
            self.outline_task = None;
            return self.outline.update(cx, |o, cx| o.set(vec![], cx));
        };
        self.outline_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let (text, language) = tab.read_with(cx, |tab, cx| (tab.text(cx), tab.language));
            let headings =
                cx.background_executor().spawn(async move { outline::outline(&text.to_string(), language) }).await;
            let _ = this.update(cx, |this, cx| this.outline.update(cx, |o, cx| o.set(headings, cx)));
        }));
    }

    /// 记住打开着的项目和文件，下次启动时恢复。
    fn remember(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let memory = self.memory(cx);
        self.store(memory, window, cx);
    }

    fn memory(&self, cx: &App) -> Memory {
        let files: Vec<_> = self.tabs.iter().filter_map(|tab| tab.read(cx).path.clone()).collect();
        let folder = self.root(cx).map(Path::to_owned);
        let project = folder.clone().map(|path| Project {
            path,
            kind: self.kind,
            engine: self.engine,
            main: self.main.clone(),
            references: self.references.read(cx).roots().to_vec(),
            files: files.clone(),
        });
        Memory { files, folder, project }
    }

    fn store(&mut self, memory: Memory, window: &mut Window, cx: &mut Context<Self>) {
        let session = cx.global_mut::<Session>();
        let result = session
            .set("files", memory.files)
            .and_then(|()| session.set("folder", memory.folder))
            .and_then(|()| memory.project.map_or(Ok(()), |project| session.remember_project(project, false)));
        self.report_state(result, window, cx);
    }

    fn report_state(&self, result: std::io::Result<()>, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = result {
            let text = fill(t(Msg::NoticeStateFailed), &[("error", &e)]);
            self.notify_user(NotificationType::Warning, text, window, cx);
        }
    }

    // ---- 保存 ----

    /// 保存一个标签；`save_as` 或者还没有名字时先问存在哪里。返回有没有存好。
    pub fn save(&mut self, tab: Entity<Tab>, save_as: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        cx.spawn_in(window, async move |this, cx| {
            // 出错只可能是窗口已经关了
            Self::save_steps(&this, &tab, save_as, cx).await.unwrap_or(false)
        })
    }

    async fn save_steps(
        this: &WeakEntity<Self>,
        tab: &Entity<Tab>,
        save_as: bool,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool> {
        if tab.read_with(cx, |tab, _| tab.saving || (tab.locked() && !save_as)) {
            return Ok(false);
        }
        let (old, stamp, name) = tab.read_with(cx, |tab, _| (tab.path.clone(), tab.stamp, tab.name()));
        let path = match old.clone().filter(|_| !save_as) {
            Some(path) => {
                // 磁盘上的文件和我们上次见到的不同，就先问
                let checked = cx.background_spawn({
                    let path = path.clone();
                    async move {
                        match stamp {
                            Some(stamp) => file::changed(&path, &stamp).map(|c| c == Change::Modified),
                            None => path.try_exists(),
                        }
                    }
                });
                // 查不了就不拦：真有问题的话，下面写文件也会失败并报告
                if checked.await.unwrap_or(false) {
                    let answer = this.update_in(cx, |_, window, cx| {
                        window.prompt(
                            PromptLevel::Warning,
                            &fill(t(Msg::PromptChanged), &[("name", &name)]),
                            Some(t(Msg::PromptChangedDetail)),
                            &[PromptButton::new(t(Msg::PromptOverwrite)), PromptButton::cancel(t(Msg::PromptCancel))],
                            cx,
                        )
                    })?;
                    if answer.await != Ok(0) {
                        return Ok(false);
                    }
                }
                path
            }
            None => match Self::ask_path(this, tab, cx).await? {
                Some(path) => path,
                None => return Ok(false),
            },
        };

        let (text, format) = tab.update(cx, |tab, cx| {
            tab.saving = true;
            (tab.text(cx), tab.format)
        });
        let written = cx.background_spawn({
            let (path, text) = (path.clone(), text.clone());
            async move { file::save(&path, &text.to_string(), format) }
        });
        let result = written.await;
        this.update_in(cx, |this, window, cx| {
            tab.update(cx, |tab, _| tab.saving = false);
            match result {
                Ok(stamp) => {
                    tab.update(cx, |tab, cx| tab.saved(path.clone(), text, stamp, cx));
                    if old.as_ref() != Some(&path) {
                        // 用户自己选的位置，在项目以外也接着改
                        tab.update(cx, |tab, _| tab.allowed = true);
                        this.classify(tab, cx);
                        this.refresh_files(cx);
                        this.remember(window, cx);
                    } else {
                        this.detect(cx);
                    }
                    let auto = cx.global::<Session>().auto_build && !this.saving_all && !this.closing;
                    if auto && is_tex_source(&path) && !tab.read(cx).reference {
                        this.build(false, window, cx);
                    }
                    true
                }
                Err(e) => {
                    let text = fill(t(Msg::NoticeSaveFailed), &[("name", &display_name(&path)), ("error", &e)]);
                    this.notify_user(NotificationType::Error, text, window, cx);
                    false
                }
            }
        })
    }

    /// 问存在哪里。覆盖已有文件时由系统的窗口确认。
    async fn ask_path(
        this: &WeakEntity<Self>,
        tab: &Entity<Tab>,
        cx: &mut AsyncWindowContext,
    ) -> Result<Option<PathBuf>> {
        let answer = this.update_in(cx, |this, _, cx| {
            let tab = tab.read(cx);
            let parent = tab.path.as_deref().and_then(Path::parent).or(this.root(cx));
            let dir = parent.map(Path::to_owned).or_else(std::env::home_dir).unwrap_or_default();
            let name = if tab.path.is_some() { tab.name().to_string() } else { format!("{}.md", tab.name()) };
            cx.prompt_for_new_path(&dir, Some(&name))
        })?;
        let path = match answer.await {
            Ok(Ok(Some(path))) => path,
            Ok(Err(e)) => {
                this.update_in(cx, |this, window, cx| this.dialog_failed(&e, window, cx))?;
                return Ok(None);
            }
            _ => return Ok(None),
        };
        // 两个标签写同一个文件，后存的会盖掉先存的
        let taken = this.update_in(cx, |this, window, cx| {
            let other = this.find(&path, cx).is_some_and(|other| other != *tab) || in_other_window(&path, window, cx);
            if other {
                let text = fill(t(Msg::NoticeAlreadyOpen), &[("name", &display_name(&path))]);
                this.notify_user(NotificationType::Warning, text, window, cx);
            }
            other
        })?;
        Ok((!taken).then_some(path))
    }

    fn dialog_failed(&mut self, error: &dyn std::fmt::Display, window: &mut Window, cx: &mut Context<Self>) {
        let text = fill(t(Msg::NoticeDialogFailed), &[("error", error)]);
        self.notify_user(NotificationType::Error, text, window, cx);
    }

    /// 看看打开着的文件有没有被别的程序改过。
    fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let watched: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| !tab.read(cx).saving)
            .filter_map(|tab| Some((tab.clone(), tab.read(cx).path.clone()?, tab.read(cx).stamp?)))
            .collect();
        let work = cx.background_spawn(async move {
            let mut found = vec![];
            for (tab, path, stamp) in watched {
                match file::changed(&path, &stamp) {
                    Ok(Change::Deleted) => found.push((tab, stamp, None)),
                    // 正在被写、读到一半的内容可能不是文本，下次再看
                    Ok(Change::Modified) => {
                        if let Ok(loaded) = file::load(&path) {
                            found.push((tab, stamp, Some(loaded)));
                        }
                    }
                    _ => {}
                }
            }
            found
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                for (tab, stamp, loaded) in found {
                    let (current, dirty, saving, conflict, name) = {
                        let t = tab.read(cx);
                        (t.stamp, t.dirty(), t.saving, t.conflict, t.name())
                    };
                    // 查的时候刚好保存了，结果就过时了
                    if current != Some(stamp) || saving || !this.tabs.contains(&tab) {
                        continue;
                    }
                    let locked = tab.read(cx).locked();
                    let msg = match loaded {
                        // 只是参考，不用我们替它存回去
                        None if locked => {
                            tab.update(cx, |tab, _| tab.stamp = None);
                            Msg::NoticeReferenceDeleted
                        }
                        None => {
                            tab.update(cx, |tab, cx| tab.deleted(cx));
                            Msg::NoticeDeleted
                        }
                        Some(loaded) if !dirty => {
                            tab.update(cx, |tab, cx| tab.reload(loaded, window, cx));
                            if locked {
                                continue;
                            }
                            Msg::NoticeReloaded
                        }
                        Some(_) if !conflict => {
                            tab.update(cx, |tab, _| tab.conflict = true);
                            Msg::NoticeChangedUnsaved
                        }
                        Some(_) => continue,
                    };
                    this.notify_user(NotificationType::Info, fill(t(msg), &[("name", &name)]), window, cx);
                }
            });
        })
        .detach();
    }

    // ---- 关闭 ----

    /// 关掉一些标签，有没保存的先问。返回是不是都关了。
    pub fn close(&mut self, tabs: Vec<Entity<Tab>>, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if self.closing {
            return Task::ready(false);
        }
        let dirty: Vec<_> = tabs.iter().filter(|tab| tab.read(cx).dirty()).cloned().collect();
        if dirty.is_empty() {
            self.remove(&tabs, window, cx);
            return Task::ready(true);
        }
        self.closing = true;
        let message = match &dirty[..] {
            [one] => fill(t(Msg::PromptUnsavedOne), &[("name", &one.read(cx).name())]),
            many => fill(t(Msg::PromptUnsavedMany), &[("n", &many.len())]),
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(t(Msg::PromptUnsavedDetail)),
            &[
                PromptButton::ok(t(Msg::PromptSave)),
                PromptButton::new(t(Msg::PromptDiscard)),
                PromptButton::cancel(t(Msg::PromptCancel)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let mut go = match answer.await {
                Ok(0) => {
                    let mut all = true;
                    for tab in dirty {
                        let Ok(saved) = this.update_in(cx, |this, window, cx| this.save(tab, false, window, cx)) else {
                            return false;
                        };
                        all = saved.await;
                        if !all {
                            break;
                        }
                    }
                    all
                }
                Ok(1) => true,
                _ => false,
            };
            let _ = this
                .update_in(cx, |this, window, cx| {
                    this.closing = false;
                    if go {
                        this.remove(&tabs, window, cx);
                    }
                })
                .inspect_err(|_| go = false);
            go
        })
    }

    fn remove(&mut self, tabs: &[Entity<Tab>], window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.retain(|tab| !tabs.contains(tab));
        for tab in tabs {
            tab.update(cx, |tab, cx| tab.forget_draft(cx));
            if self.active.as_ref() == Some(tab) {
                self.active = None;
            }
            self.dock.update(cx, |dock, cx| dock.remove_panel(tab.clone(), window, cx));
        }
        if self.tabs.is_empty() {
            self.focus.focus(window, cx);
        }
        if self.active.is_none() {
            // 界面库会显示旁边的标签，并在稍后通知我们；这里先保证总有一个当前标签
            self.active = self.tabs.last().cloned();
            self.update_outline(Duration::ZERO, cx);
        }
        self.remember(window, cx);
        cx.notify();
    }

    /// 用户要关窗口：没有没保存的就让它关，否则先问，问完自己关。
    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.tabs.iter().any(|tab| tab.read(cx).dirty()) {
            return true;
        }
        self.close_window(window, cx).detach();
        false
    }

    /// 处理完没保存的内容后关掉窗口。返回有没有关。
    pub fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        // 只处理没保存的：其他标签留着，下次启动时还要打开
        let dirty = self.tabs.iter().filter(|tab| tab.read(cx).dirty()).cloned().collect();
        let before = self.memory(cx);
        let closed = self.close(dirty, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let closed = closed.await;
            if closed {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.store(before, window, cx);
                    window.remove_window();
                });
            }
            closed
        })
    }

    // ---- 命令 ----

    fn ask_open(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let directories = ask != Ask::Files;
        let options = PathPromptOptions { files: !directories, directories, multiple: !directories, prompt: None };
        let answer = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(Ok(Some(paths))) if ask == Ask::Reference => this.add_references(paths, window, cx),
                Ok(Ok(Some(paths))) => this.open_paths(paths, window, cx),
                Ok(Err(e)) => this.dialog_failed(&e, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    fn save_active(&mut self, save_as: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active.clone() {
            self.save(tab, save_as, window, cx).detach();
        }
    }

    fn step_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, panels, at)) = self.active.as_ref().and_then(|tab| self.group_of(tab, cx)) else { return };
        let n = panels.len();
        // 组里可能还有 PDF，跳过
        let mut others = (1..n).map(|i| panels[(at + if forward { i } else { n - i }) % n]);
        let next = others.find_map(|id| self.tabs.iter().find(|tab| PanelId::from(tab.entity_id()) == id));
        if let Some(tab) = next.cloned() {
            self.show(&tab, window, cx);
        }
    }

    fn split(&mut self, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone() else { return };
        let Some((node, panels, _)) = self.group_of(&tab, cx) else { return };
        if panels.len() < 2 {
            return self.notify_user(NotificationType::Info, t(Msg::NoticeSplitAlone).to_owned(), window, cx);
        }
        let id = PanelId::from(tab.entity_id());
        self.dock.update(cx, |dock, cx| dock.split_at(node, id, placement, window, cx));
        self.show(&tab, window, cx);
    }

    fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wrap = !cx.global::<Session>().wrap;
        cx.global_mut::<Session>().wrap = wrap;
        for (_, workspace) in cx.global::<Session>().windows.clone() {
            let tabs = if workspace == cx.weak_entity() {
                self.tabs.clone()
            } else {
                workspace.read_with(cx, |w, _| w.tabs.clone()).unwrap_or_default()
            };
            for tab in tabs {
                let editor = tab.read(cx).editor.clone();
                editor.update(cx, |e, cx| e.set_soft_wrap(wrap, window, cx));
            }
        }
        self.set_state("wrap", json!(wrap), window, cx);
    }

    fn toggle_dark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = !cx.theme().mode.is_dark();
        Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
        self.set_state("dark", json!(dark), window, cx);
    }

    fn switch_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lang = if i18n::lang() == Lang::Zh { Lang::En } else { Lang::Zh };
        crate::set_language(lang);
        self.set_state("lang", json!(lang.code()), window, cx);
    }

    /// 记住一项设置，并让所有窗口的菜单跟上。
    fn set_state(&mut self, key: &str, value: serde_json::Value, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.global_mut::<Session>().set(key, value);
        self.report_state(result, window, cx);
        self.refresh_menus(cx);
    }

    /// 重建菜单，让所有窗口跟上。
    fn refresh_menus(&self, cx: &mut Context<Self>) {
        set_menus(cx);
        // 更新途中不能再更新自己，等这一步做完
        cx.defer(|cx| {
            for (_, workspace) in cx.global::<Session>().windows.clone() {
                let _ = workspace.update(cx, |w, cx| w.reload_menu(cx));
            }
            cx.refresh_windows();
        });
    }

    fn status(&self, cx: &mut Context<Self>) -> StatusBar {
        let bar = StatusBar::new();
        let bar = if cx.global::<Session>().recovery_works() {
            bar
        } else {
            bar.left(div().text_color(cx.theme().warning).child(t(Msg::StatusRecoveryOff)))
        };
        let bar = match &self.active {
            Some(tab) => Self::document_status(bar, tab.read(cx), cx),
            None => bar,
        };
        let bar = self.build_status(bar, cx);
        bar.when(self.root(cx).is_some(), |bar| bar.right(self.kind_button(cx)))
    }

    /// 编译到哪一步，有几个问题。正在编译时点一下停止，之后点一下看问题。
    fn build_status(&self, bar: StatusBar, cx: &App) -> StatusBar {
        let button = |label: String| Button::new("build-status").ghost().xsmall().label(label);
        let label = match self.build {
            BuildState::Idle => return bar,
            BuildState::Running => {
                let stop = button(t(Msg::StatusBuilding).to_owned()).tooltip(t(Msg::CommandCancelBuild));
                return bar.left(stop.on_click(|_, window, cx| window.dispatch_action(Box::new(CancelBuild), cx)));
            }
            BuildState::Done => t(Msg::StatusBuilt),
            BuildState::Failed => t(Msg::StatusBuildFailed),
        };
        let problems = self.problems.read(cx);
        let counts = [(Level::Error, "✕"), (Level::Warning, "⚠")].map(|(level, sign)| (problems.count(level), sign));
        let label =
            counts.iter().filter(|(n, _)| *n > 0).fold(label.to_owned(), |l, (n, sign)| format!("{l}  {sign} {n}"));
        let show =
            |_: &ClickEvent, window: &mut Window, cx: &mut App| window.dispatch_action(Box::new(ToggleProblems), cx);
        bar.left(button(label).on_click(show))
    }

    /// 右下角的项目类型，点开可以改。
    fn kind_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (chosen, detected, this) = (self.kind, self.detected, cx.weak_entity());
        let (latex, engine) = (self.kind() == Kind::Latex, self.engine);
        Button::new("project-kind")
            .ghost()
            .xsmall()
            .label(fill(t(Msg::ProjectLabel), &[("kind", &kind_name(self.kind()))]))
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                let item = |label: String, kind: Option<Kind>| {
                    let this = this.clone();
                    PopupMenuItem::new(label).checked(chosen == kind).on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.set_kind(kind, window, cx));
                    })
                };
                let auto = fill(t(Msg::ProjectAuto), &[("kind", &kind_name(detected))]);
                let kinds = Kind::ALL.map(|kind| item(kind_name(kind).to_owned(), Some(kind)));
                let menu =
                    kinds.into_iter().fold(menu.item(item(auto, None)).separator(), |menu, item| menu.item(item));
                if !latex {
                    return menu;
                }
                // 再点一次已经选中的，就回到默认
                Engine::ALL.into_iter().fold(menu.separator(), |menu, other| {
                    let this = this.clone();
                    let choice = (engine != Some(other)).then_some(other);
                    let item = PopupMenuItem::new(other.name()).checked(engine == Some(other));
                    menu.item(item.on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.engine = choice;
                            this.remember(window, cx);
                        });
                    }))
                })
            })
    }

    fn document_status(bar: StatusBar, tab: &Tab, cx: &App) -> StatusBar {
        let editor = tab.editor.read(cx);
        let at = editor.cursor_position();
        // 按字数算列：一个汉字是一列
        let start = editor.text().position_to_offset(&Position::new(at.line, 0));
        let column = editor.text().slice(start..editor.cursor()).chars().count() + 1;
        let position = fill(t(Msg::StatusPosition), &[("line", &(at.line + 1)), ("column", &column)]);
        bar.when(tab.dirty(), |bar| bar.left(t(Msg::StatusUnsaved)))
            .right(position)
            .right(tab.format.encoding.name())
            .right(if tab.format.crlf { "CRLF" } else { "LF" })
            .right(tab.language.name().unwrap_or(t(Msg::DocumentPlain)))
    }
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|x| extensions.iter().any(|other| x.eq_ignore_ascii_case(other)))
}

fn is_pdf(path: &Path) -> bool {
    has_extension(path, &["pdf"])
}

/// 改了它，LaTeX 就该重新编译。
fn is_tex_source(path: &Path) -> bool {
    has_extension(path, &["tex", "ltx", "bib", "sty", "cls", "tikz", "def", "bst"])
}

/// 要用户选什么。
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Files,
    Project,
    Reference,
}

fn kind_name(kind: Kind) -> &'static str {
    t(match kind {
        Kind::Quarto => Msg::ProjectQuarto,
        Kind::Latex => Msg::ProjectLatex,
        Kind::Folder => Msg::ProjectFolder,
    })
}

/// 文件在另一个窗口里打开着的话，是哪个窗口、哪个标签。
fn other_window(path: &Path, window: &Window, cx: &App) -> Option<(AnyWindowHandle, Entity<Workspace>, Entity<Tab>)> {
    cx.global::<Session>().windows.iter().filter(|(handle, _)| *handle != window.window_handle()).find_map(
        |(handle, workspace)| {
            let workspace = workspace.upgrade()?;
            // 只读的不算
            let tab = workspace.read(cx).find(path, cx).filter(|tab| !tab.read(cx).locked())?;
            Some((*handle, workspace, tab))
        },
    )
}

fn in_other_window(path: &Path, window: &Window, cx: &App) -> bool {
    other_window(path, window, cx).is_some()
}

fn focus_in_other_window(path: &Path, window: &Window, cx: &mut App) -> bool {
    let Some((handle, workspace, tab)) = other_window(path, window, cx) else { return false };
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |w, cx| w.show(&tab, window, cx));
        });
    });
    true
}

impl Drop for Workspace {
    /// 窗口关了，不能让编译在后台一直跑。
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.active.as_ref().map(|tab| {
            let tab = tab.read(cx);
            format!("{}{}", if tab.dirty() { "● " } else { "" }, tab.name())
        });
        let title = name.map_or_else(|| "Triscript".to_owned(), |name| format!("{name} — Triscript"));
        window.set_window_title(&title);

        let weak = cx.weak_entity();
        let title_bar = TitleBar::new()
            .on_close_window(move |_, window, cx| {
                if weak.update(cx, |this, cx| this.should_close(window, cx)).unwrap_or(true) {
                    window.remove_window();
                }
            })
            .child(self.menu_bar.clone())
            .child(div().pr_4().text_sm().text_color(cx.theme().muted_foreground).child(title));

        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewFile, window, cx| this.new_file(window, cx)))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| this.ask_open(Ask::Files, window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.ask_open(Ask::Project, window, cx)))
            .on_action(cx.listener(|this, _: &AddReference, window, cx| this.ask_open(Ask::Reference, window, cx)))
            .on_action(cx.listener(|this, OpenRecent(path): &OpenRecent, window, cx| {
                this.open_paths(vec![path.clone()], window, cx);
            }))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save_active(false, window, cx)))
            .on_action(cx.listener(|this, _: &SaveAs, window, cx| this.save_active(true, window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let Some(tab) = this.active.clone() {
                    this.close(vec![tab], window, cx).detach();
                }
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.step_tab(true, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| this.step_tab(false, window, cx)))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| this.split(Placement::Right, window, cx)))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| this.split(Placement::Bottom, window, cx)))
            .on_action(cx.listener(|this, _: &Build, window, cx| this.build(true, window, cx)))
            .on_action(cx.listener(|this, _: &CancelBuild, _, cx| this.cancel_build(cx)))
            .on_action(cx.listener(|this, _: &ToggleAutoBuild, window, cx| this.toggle_auto_build(window, cx)))
            .on_action(cx.listener(|this, _: &ShowInPdf, window, cx| this.show_in_pdf(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSync, window, cx| this.toggle_sync(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleProblems, window, cx| this.toggle_problems(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.dock.update(cx, |dock, cx| dock.toggle_dock(DockPlacement::Left, window, cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleWrap, window, cx| this.toggle_wrap(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleDark, window, cx| this.toggle_dark(window, cx)))
            .on_action(cx.listener(|this, _: &SwitchLanguage, window, cx| this.switch_language(window, cx)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.open_paths(paths.paths().to_vec(), window, cx);
            }))
            .child(title_bar)
            .child(div().relative().flex_1().min_h_0().child(self.dock.clone()).when(
                self.tabs.is_empty() && self.pdfs.is_empty(),
                |d| {
                    d.child(
                        h_flex()
                            .absolute()
                            .inset_0()
                            .justify_center()
                            .text_color(cx.theme().muted_foreground)
                            .child(t(Msg::WelcomeHint)),
                    )
                },
            ))
            .child(self.status(cx))
    }
}
