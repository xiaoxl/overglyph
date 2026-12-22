//! 一个窗口：菜单栏、侧栏、标签区、状态栏，以及打开、保存、关闭的流程。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::dock::{
    DockArea, DockEvent, DockLayout, DockPlacement, DockSkin, InsertTarget, NodeId, PaneRef, PanelId, PanelStyle,
    panel_handle,
};
use gpui_kit::component::input::{Position, RopeExt as _};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{ActiveTheme as _, Placement, Theme, ThemeMode, TitleBar, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Lang, Msg, fill, t};
use latexmd_core::file::{self, Change, LoadError, Loaded};
use latexmd_core::outline;
use serde_json::json;

use crate::actions::*;
use crate::editor::{Source, Tab, TabEvent};
use crate::session::Session;
use crate::sidebar::{Files, GoToLine, OpenPath, Outline};

/// 停止输入多久后更新大纲。
const OUTLINE_DELAY: Duration = Duration::from_millis(200);

/// 一个窗口。
pub struct Workspace {
    focus: FocusHandle,
    dock: Entity<DockArea>,
    _skin: Rc<DockSkin>,
    menu_bar: Entity<AppMenuBar>,
    files: Entity<Files>,
    outline: Entity<Outline>,
    tabs: Vec<Entity<Tab>>,
    active: Option<Entity<Tab>>,
    /// 每个标签上次在哪一组，用来发现用户把它拖到了别处。
    groups: HashMap<EntityId, NodeId>,
    untitled: usize,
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
        let files = cx.new(Files::new);
        let outline = cx.new(Outline::new);
        let (files_panel, outline_panel) = (panel_handle(files.clone()), panel_handle(outline.clone()));
        let layout = DockLayout::v_split()
            .child(DockLayout::tabs().panel_view(files_panel, cx), None)
            .child(DockLayout::tabs().panel_view(outline_panel, cx), Some(px(280.)));
        dock.update(cx, |dock, cx| {
            dock.set_dock(DockPlacement::Left, layout, window, cx);
            dock.set_dock_size(DockPlacement::Left, px(230.), window, cx);
        });
        let subscriptions = vec![
            cx.subscribe_in(&files, window, |this, _, OpenPath(path), window, cx| {
                this.open_paths(vec![path.clone()], window, cx);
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
                    this.files.update(cx, |files, cx| files.refresh(cx));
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
            outline,
            tabs: vec![],
            active: None,
            groups: HashMap::new(),
            untitled: 0,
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
        self.add_tab(Source::New(self.untitled), window, cx);
    }

    /// 恢复一份上次没保存的内容。
    pub fn restore(&mut self, draft: latexmd_core::recovery::Draft, window: &mut Window, cx: &mut Context<Self>) {
        if draft.path.is_none() {
            self.untitled += 1;
        }
        self.add_tab(Source::Draft(draft, self.untitled), window, cx);
    }

    /// 打开文件夹。
    pub fn open_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.files.update(cx, |files, cx| files.set_root(path, cx));
        self.remember(window, cx);
    }

    /// 打开一些文件或文件夹。已经打开的只切过去。
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move {
            let load = |path: PathBuf| {
                let path = std::path::absolute(&path).unwrap_or(path);
                if path.is_dir() {
                    return (path, None);
                }
                let loaded = file::load(&path);
                (path, Some(loaded))
            };
            paths.into_iter().map(load).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let loaded = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                for (path, result) in loaded {
                    match result {
                        None => this.open_folder(path, window, cx),
                        Some(result) => this.opened(path, result, window, cx),
                    }
                }
                this.remember(window, cx);
            });
        })
        .detach();
    }

    fn opened(
        &mut self,
        path: PathBuf,
        result: Result<Loaded, LoadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.find(&path, cx) {
            return self.show(&tab, window, cx);
        }
        if focus_in_other_window(&path, window, cx) {
            return;
        }
        let name = display_name(&path);
        match result {
            Ok(loaded) => {
                if loaded.mixed_newlines {
                    let text = fill(t(Msg::NoticeMixedNewlines), &[("name", &name)]);
                    self.notify_user(NotificationType::Info, text, window, cx);
                }
                self.add_tab(Source::File(path, loaded), window, cx);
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

    /// 切到一个标签。
    pub fn show(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |dock, cx| dock.select_panel(PanelId::from(tab.entity_id()), window, cx));
        tab.focus_handle(cx).focus(window, cx);
        self.activate(tab.clone(), cx);
    }

    fn add_tab(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let tab = cx.new(|cx| Tab::new(source, window, cx));
        self._subscriptions.push(cx.subscribe_in(&tab, window, |this, tab, event, window, cx| match event {
            TabEvent::Focused => this.activate(tab.clone(), cx),
            // 别的组里露出一个标签（例如拆分以后），不影响当前标签
            TabEvent::Shown => {
                let group = |tab| this.group_of(tab, cx).map(|(node, ..)| node);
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
        }));
        // 状态栏的行列；光标闪烁也会触发，但那时窗口本来就要重画
        self._subscriptions.push(cx.observe(&tab.read(cx).editor.clone(), |_, _, cx| cx.notify()));

        let group = self.active.as_ref().and_then(|tab| self.group_of(tab, cx));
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
    }

    /// 标签所在的那一组：组的编号、组里的标签、它是第几个。
    fn group_of(&self, tab: &Entity<Tab>, cx: &App) -> Option<(NodeId, Vec<PanelId>, usize)> {
        let id = PanelId::from(tab.entity_id());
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

    /// 记住打开着的文件夹和文件，下次启动时恢复。
    fn remember(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files: Vec<_> = self.tabs.iter().filter_map(|tab| tab.read(cx).path.clone()).collect();
        let folder = self.files.read(cx).root().map(Path::to_owned);
        let session = cx.global_mut::<Session>();
        // 不是 UTF-8 的路径存不进 JSON，那就这一次不记
        let result = session.set("files", json!(files)).and_then(|()| session.set("folder", json!(folder)));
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
        if tab.read_with(cx, |tab, _| tab.saving) {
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
                        this.files.update(cx, |files, cx| files.refresh(cx));
                        this.remember(window, cx);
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
            let parent = tab.path.as_deref().and_then(Path::parent).or(this.files.read(cx).root());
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
                    let msg = match loaded {
                        None => {
                            tab.update(cx, |tab, cx| tab.deleted(cx));
                            Msg::NoticeDeleted
                        }
                        Some(loaded) if !dirty => {
                            tab.update(cx, |tab, cx| tab.reload(loaded, window, cx));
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
        let closed = self.close(dirty, window, cx);
        cx.spawn_in(window, async move |_, cx| {
            let closed = closed.await;
            if closed {
                let _ = cx.update(|window, _| window.remove_window());
            }
            closed
        })
    }

    // ---- 命令 ----

    fn ask_open(&mut self, directories: bool, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: !directories, directories, multiple: !directories, prompt: None };
        let answer = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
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
        let next = panels[(at + if forward { 1 } else { n - 1 }) % n];
        if let Some(tab) = self.tabs.iter().find(|tab| PanelId::from(tab.entity_id()) == next).cloned() {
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
        if let Err(e) = cx.global_mut::<Session>().set(key, value) {
            let text = fill(t(Msg::NoticeStateFailed), &[("error", &e)]);
            self.notify_user(NotificationType::Warning, text, window, cx);
        }
        let wrap = cx.global::<Session>().wrap;
        set_menus(wrap, cx);
        // 更新途中不能再更新自己，等这一步做完
        cx.defer(|cx| {
            for (_, workspace) in cx.global::<Session>().windows.clone() {
                let _ = workspace.update(cx, |w, cx| w.reload_menu(cx));
            }
            cx.refresh_windows();
        });
    }

    fn status(&self, cx: &App) -> StatusBar {
        let bar = StatusBar::new();
        let bar = if cx.global::<Session>().recovery_works() {
            bar
        } else {
            bar.left(div().text_color(cx.theme().warning).child(t(Msg::StatusRecoveryOff)))
        };
        let Some(tab) = &self.active else { return bar };
        let tab = tab.read(cx);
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

fn display_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// 文件在另一个窗口里打开着的话，是哪个窗口、哪个标签。
fn other_window(path: &Path, window: &Window, cx: &App) -> Option<(AnyWindowHandle, Entity<Workspace>, Entity<Tab>)> {
    cx.global::<Session>().windows.iter().filter(|(handle, _)| *handle != window.window_handle()).find_map(
        |(handle, workspace)| {
            let workspace = workspace.upgrade()?;
            let tab = workspace.read(cx).find(path, cx)?;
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
        let title = name.map_or_else(|| "latexmd".to_owned(), |name| format!("{name} — latexmd"));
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
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| this.ask_open(false, window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.ask_open(true, window, cx)))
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
            .child(div().relative().flex_1().min_h_0().child(self.dock.clone()).when(self.tabs.is_empty(), |d| {
                d.child(
                    h_flex()
                        .absolute()
                        .inset_0()
                        .justify_center()
                        .text_color(cx.theme().muted_foreground)
                        .child(t(Msg::WelcomeHint)),
                )
            }))
            .child(self.status(cx))
    }
}
