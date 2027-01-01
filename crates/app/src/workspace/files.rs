//! Operations in the file tree, search, and noticing files changed by other programs.

use std::collections::HashSet;

use overglyph_core::folder;
use overglyph_tex::quicktex::Folders;

use super::*;
use crate::watch::Watch;

/// How long to wait after a change before looking; other programs often write many files in a row.
const WATCH_DELAY: Duration = Duration::from_millis(300);

impl Workspace {
    /// Starts watching the open folder.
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

    /// Switches to watching the folders shown now and the open files.
    pub(super) fn update_watch(&mut self, cx: &App) {
        let Some(watch) = &mut self.watch else { return };
        let mut dirs: HashSet<PathBuf> = self.files.read(cx).shown().collect();
        dirs.extend(self.tabs.iter().filter_map(|tab| Some(tab.read(cx).path.as_ref()?.parent()?.to_owned())));
        watch.set(dirs);
    }

    /// Rescans the labels, citations and files in the project in the background, for completion.
    pub(super) fn update_library(&mut self, cx: &mut Context<Self>) {
        let root = self.root(cx).map(Path::to_owned);
        let (old, main) = (self.library.borrow().index.clone(), self.entry.clone().or(self.main.clone()));
        let work = cx.background_spawn(async move {
            let index = root.as_ref().map(|root| old.refresh(root)).unwrap_or_default();
            let main = main.or_else(|| project::main_files(root.as_ref()?).into_iter().next());
            let folders = main.as_ref().map(|main| Folders::of(main).all().to_vec()).unwrap_or_default();
            (index.into(), main.and_then(|main| Some(main.parent()?.to_owned())).or(root), folders.into())
        });
        self.indexing = cx.spawn(async move |this, cx| {
            let (index, base, folders) = work.await;
            let _ = this.update(cx, |this, _| {
                let mut library = this.library.borrow_mut();
                (library.index, library.base, library.folders) = (index, base, folders);
            });
        });
    }

    fn file_failed(&self, path: &Path, error: impl std::fmt::Display, window: &mut Window, cx: &mut App) {
        let text = fill(t(Msg::NoticeFileFailed), &[("name", &display_name(path)), ("error", &error)]);
        self.notify_user(NotificationType::Error, text, window, cx);
    }

    /// Creates a file or folder; a new file is opened right away.
    pub(super) fn create_entry(&mut self, path: PathBuf, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        match folder::create(&path, is_dir) {
            Ok(()) if !is_dir => self.open_paths(vec![path], window, cx),
            Ok(()) => {}
            Err(e) => self.file_failed(&path, reason(&e), window, cx),
        }
        self.refresh_files(cx);
    }

    /// Renames; open files move along.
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

    /// Moves to the trash after asking. Unsaved content stays in its tab.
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

    // ---- Search ----

    /// The search panel.
    pub fn find_panel(&self) -> &Entity<Find> {
        &self.find
    }

    /// Opens the search panel, filled in with the selected text.
    pub(super) fn find_in_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.active.as_ref().map(|tab| {
            let editor = tab.read(cx).editor.read(cx);
            editor.text().slice(editor.selected_range()).to_string()
        });
        let selected = selected.filter(|text| !text.is_empty() && !text.contains('\n'));
        let find = self.find.clone();
        self.dock.update(cx, |dock, cx| dock.select(find.entity_id(), cx));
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

/// The system's message is not necessarily in the UI language, so the common ones are written here.
fn reason(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => t(Msg::NoticeNameTaken).to_owned(),
        _ => error.to_string(),
    }
}
