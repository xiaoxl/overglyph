//! 文件树里的操作、搜索，以及发现别的程序改了文件。

use std::collections::HashSet;

use overglyph_core::folder;

use super::*;
use crate::watch::Watch;

/// 有变化后等一会儿再看，别的程序常常连着写很多文件。
const WATCH_DELAY: Duration = Duration::from_millis(300);

impl Workspace {
    /// 开始盯着打开的文件夹。
    pub(super) fn start_watching(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((watch, changes)) = Watch::start() else { return };
        self.watch = Some(watch);
        self.watching = cx.spawn_in(window, async move |this, cx| {
            while changes.recv().await.is_ok() {
                cx.background_executor().timer(WATCH_DELAY).await;
                let _ = changes.try_recv();
                let seen = this.update_in(cx, |this, window, cx| {
                    this.refresh_files(cx);
                    this.check_disk(true, window, cx);
                });
                if seen.is_err() {
                    break;
                }
            }
        });
    }

    /// 换成盯着现在显示的文件夹和打开的文件。
    pub(super) fn update_watch(&mut self, cx: &App) {
        let Some(watch) = &mut self.watch else { return };
        let mut dirs: HashSet<PathBuf> = self.files.read(cx).shown().chain(self.references.read(cx).shown()).collect();
        dirs.extend(self.tabs.iter().filter_map(|tab| Some(tab.read(cx).path.as_ref()?.parent()?.to_owned())));
        watch.set(dirs);
    }

    /// 后台重新看一遍项目里的标签、文献和文件，给补全用。
    pub(super) fn update_library(&mut self, cx: &mut Context<Self>) {
        let root = self.root(cx).map(Path::to_owned);
        let (old, main) = (self.library.borrow().index.clone(), self.entry.clone().or(self.main.clone()));
        let work = cx.background_spawn(async move {
            let index = root.as_ref().map(|root| old.refresh(root)).unwrap_or_default();
            let main = main.or_else(|| project::main_files(root.as_ref()?).into_iter().next());
            Library { index: index.into(), base: main.and_then(|main| Some(main.parent()?.to_owned())).or(root) }
        });
        self.indexing = cx.spawn(async move |this, cx| {
            let library = work.await;
            let _ = this.update(cx, |this, _| *this.library.borrow_mut() = library);
        });
    }

    fn file_failed(&self, path: &Path, error: impl std::fmt::Display, window: &mut Window, cx: &mut App) {
        let text = fill(t(Msg::NoticeFileFailed), &[("name", &display_name(path)), ("error", &error)]);
        self.notify_user(NotificationType::Error, text, window, cx);
    }

    /// 新建文件或文件夹，文件建好就打开。
    pub(super) fn create_entry(&mut self, path: PathBuf, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        match folder::create(&path, is_dir) {
            Ok(()) if !is_dir => self.open_paths(vec![path], window, cx),
            Ok(()) => {}
            Err(e) => self.file_failed(&path, reason(&e), window, cx),
        }
        self.refresh_files(cx);
    }

    /// 改名，打开着的文件跟着换位置。
    pub(super) fn rename_entry(&mut self, from: PathBuf, to: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(watch) = &mut self.watch {
            watch.release(&from);
        }
        if let Err(e) = folder::rename(&from, &to) {
            self.file_failed(&from, reason(&e), window, cx);
            return self.update_watch(cx);
        }
        let moved = |path: &Path| {
            let rest = path.strip_prefix(&from).ok()?;
            Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) })
        };
        for tab in self.tabs.clone() {
            if let Some(path) = tab.read(cx).path.as_deref().and_then(moved) {
                tab.update(cx, |tab, cx| tab.moved(path, cx));
            }
        }
        for path in [&mut self.main, &mut self.entry, &mut self.rendered] {
            if let Some(new) = path.as_deref().and_then(moved) {
                *path = Some(new);
            }
        }
        self.files.update(cx, |files, cx| files.moved(&moved, cx));
        self.refresh_files(cx);
        self.remember(window, cx);
        self.update_watch(cx);
    }

    /// 问过以后移到回收站。没保存的内容留在标签里。
    pub(super) fn delete_entry(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &fill(t(Msg::PromptDelete), &[("name", &display_name(&path))]),
            Some(t(Msg::PromptDeleteDetail)),
            &[PromptButton::ok(t(Msg::PromptDeleteOk)), PromptButton::cancel(t(Msg::PromptCancel))],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |this, _| {
                if let Some(watch) = &mut this.watch {
                    watch.release(&path);
                }
            });
            let gone = path.clone();
            let result = cx.background_spawn(async move { trash::delete(gone) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(e) = result {
                    this.file_failed(&path, e, window, cx);
                } else {
                    let inside = |tab: &&Entity<Tab>| tab.read(cx).path.as_ref().is_some_and(|p| p.starts_with(&path));
                    let tabs = this.tabs.iter().filter(inside).cloned().collect::<Vec<_>>();
                    let (kept, closed): (Vec<_>, Vec<_>) = tabs.into_iter().partition(|tab| tab.read(cx).dirty());
                    for tab in kept {
                        tab.update(cx, |tab, cx| tab.deleted(cx));
                    }
                    this.remove(&closed, window, cx);
                }
                this.refresh_files(cx);
                this.update_watch(cx);
            });
        })
        .detach();
    }

    // ---- 搜索 ----

    /// 搜索面板。
    pub fn find_panel(&self) -> &Entity<Find> {
        &self.find
    }

    /// 打开搜索面板，先填上选中的文字。
    pub(super) fn find_in_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.active.as_ref().map(|tab| {
            let editor = tab.read(cx).editor.read(cx);
            editor.text().slice(editor.selected_range()).to_string()
        });
        let selected = selected.filter(|text| !text.is_empty() && !text.contains('\n'));
        let find = self.find.clone();
        self.dock.update(cx, |dock, cx| {
            if !dock.is_dock_open(DockPlacement::Left) {
                dock.toggle_dock(DockPlacement::Left, window, cx);
            }
            dock.select_panel(PanelId::from(find.entity_id()), window, cx);
        });
        find.update(cx, |find, cx| find.focus_input(selected, window, cx));
    }

    pub(super) fn on_find(
        &mut self,
        find: &Entity<Find>,
        event: &FindEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            FindEvent::Start => {
                let Some(root) = self.root(cx).map(Path::to_owned) else {
                    let text = t(Msg::FilesEmpty).to_owned();
                    return self.notify_user(NotificationType::Info, text, window, cx);
                };
                let unsaved = self.tabs.iter().map(|tab| tab.read(cx)).filter(|tab| tab.dirty());
                let open = unsaved.filter_map(|tab| Some((tab.path.clone()?, tab.text(cx).to_string()))).collect();
                find.update(cx, |find, cx| find.run(root, open, cx));
            }
            FindEvent::Open(path, line, columns) => {
                self.go_to_part(path.clone(), Some(*line), columns.clone(), window, cx);
            }
        }
    }
}

/// 系统给的说明不一定是界面的语言，常见的自己写。
fn reason(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => t(Msg::NoticeNameTaken).to_owned(),
        _ => error.to_string(),
    }
}
