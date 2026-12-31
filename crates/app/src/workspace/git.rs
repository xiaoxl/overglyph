//! 运行 Git 命令，让面板、状态栏和打开着的文件跟上。

use overglyph_git::{self as git, Change, Error, File, Repo, Status};

use super::*;
use crate::editor::Commit;
use crate::git::{DiffEvent, DiffView, Form, GitEvent, GitPanel, State};

/// 看一眼文件夹和 Git 的关系。`allowed` 是用户允许过的仓库。
fn look(root: Option<PathBuf>, allowed: impl Fn(&Path) -> bool) -> State {
    let Some(root) = root else { return State::NoFolder };
    let Some(repo) = git::find(&root) else { return State::NoRepo };
    if !allowed(&repo.root) {
        return State::NotAllowed(repo);
    }
    match repo.status(&Cancel::default()) {
        Ok(status) => State::Ready(repo, status),
        Err(e) => State::Failed(explain(&e)),
    }
}

/// 给用户看的原因。
fn explain(error: &Error) -> String {
    match error {
        Error::NoGit => t(Msg::GitNoGit).to_owned(),
        Error::Cancelled => t(Msg::GitCancelled).to_owned(),
        Error::NoIdentity => t(Msg::GitIdentityHint).to_owned(),
        Error::Unresolved(paths) => {
            let names: Vec<_> = paths.iter().map(|path| display_name(path)).collect();
            fill(t(Msg::GitUnresolved), &[("names", &names.join(", "))])
        }
        Error::Rejected => t(Msg::GitRejected).to_owned(),
        Error::Diverged => t(Msg::GitDiverged).to_owned(),
        Error::Conflicts => t(Msg::GitMerging).to_owned(),
        Error::NoRemoteBranch(name) => fill(t(Msg::GitNoRemoteBranch), &[("name", name)]),
        Error::Git(why) => why.clone(),
    }
}

/// 在后台运行的命令。
type Run<T> = dyn FnOnce(&Repo, &Status, &Cancel) -> Result<T, Error> + Send;

/// 要运行的一件事。
struct Work<T> {
    /// 面板里显示的说明。
    what: Msg,
    /// 用户能不能中途停下。
    can_stop: bool,
    /// 先保存打开着的文件。
    save: bool,
    run: Box<Run<T>>,
}

impl Workspace {
    /// Git 面板。
    pub fn git_panel(&self) -> &Entity<GitPanel> {
        &self.git
    }

    /// 对比面板。
    pub fn diff(&self) -> Option<&Entity<DiffView>> {
        self.diff.as_ref()
    }

    /// 在后台重新看一遍有什么变化。正在看时又要看，看完再来一次。
    pub(super) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.git_looking, true) {
            self.git_look_again = true;
            return;
        }
        let root = self.root(cx).map(Path::to_owned);
        let allowed = cx.global::<Session>().allows_git();
        let look = cx.background_spawn(async move {
            let state = look(root.clone(), allowed);
            (root, state)
        });
        cx.spawn(async move |this, cx| {
            let (root, state) = look.await;
            let _ = this.update(cx, |this, cx| {
                this.git_looking = false;
                // 看的时候可能已经换了项目
                let same = this.root(cx) == root.as_deref();
                if same {
                    this.git.update(cx, |git, cx| git.set_state(state, cx));
                    this.refresh_diff(cx);
                    this.mark_changes(cx);
                    cx.notify();
                }
                if std::mem::take(&mut this.git_look_again) || !same {
                    this.refresh_git(cx);
                }
            });
        })
        .detach();
    }

    /// 让打开着的文件标出跟上次提交不一样的行。旧的内容只在提交变了以后重新读。
    pub(super) fn mark_changes(&mut self, cx: &mut Context<Self>) {
        let ready = self.git.read(cx).ready().map(|(repo, status)| (repo.clone(), status.clone()));
        for tab in self.tabs.clone() {
            let commit = ready.as_ref().and_then(|(repo, status)| {
                let path = tab.read(cx).path.clone()?.strip_prefix(&repo.root).ok()?.to_owned();
                let path = match status.files.iter().find(|file| file.path == path) {
                    Some(file) if file.change == Change::Added => None,
                    Some(file) => Some(file.old.clone().unwrap_or(path)),
                    None => Some(path),
                };
                Some(Commit { id: status.head.clone()?, path })
            });
            if tab.read(cx).commit() == commit.as_ref() {
                continue;
            }
            // 先记下是哪一次，免得读的时候又来一遍
            tab.update(cx, |tab, cx| tab.set_committed(commit.clone(), None, cx));
            let Some((repo, commit)) = ready.as_ref().map(|(repo, _)| repo.clone()).zip(commit) else { continue };
            let Some(path) = commit.path.clone() else { continue };
            // 不归 Git 管的（例如 `out` 里的）读不到，也就不标
            let text = cx.background_spawn(async move { repo.committed(&path, &Cancel::default()).ok().flatten() });
            cx.spawn(async move |_, cx| {
                let text = text.await;
                let _ = cx.update(|cx| {
                    tab.update(cx, |tab, cx| {
                        if tab.commit() == Some(&commit) {
                            tab.set_committed(Some(commit), text, cx);
                        }
                    })
                });
            })
            .detach();
        }
    }

    /// 打开 Git 面板。
    pub(super) fn show_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.git.entity_id();
        self.dock.update(cx, |dock, cx| dock.select(panel, cx));
        if self.git.read(cx).ready().is_some() {
            self.git.update(cx, |git, cx| git.write_message(window, cx));
        }
        self.refresh_git(cx);
    }

    /// 状态栏里的分支；点一下打开面板。
    pub(super) fn git_status(&self, bar: StatusBar, cx: &App) -> StatusBar {
        let Some((_, status)) = self.git.read(cx).ready() else { return bar };
        let mut label = status.branch.clone().unwrap_or_else(|| t(Msg::GitDetached).to_owned());
        for (sign, n) in [("↑", status.ahead), ("↓", status.behind), ("±", status.files.len())] {
            if n > 0 {
                label += &format!("  {sign}{n}");
            }
        }
        let button = Button::new("git-status").ghost().xsmall().label(label).tooltip(t(Msg::GitStatusTip));
        bar.left(button.on_click(|_, window, cx| window.dispatch_action(Box::new(ShowGit), cx)))
    }

    /// 运行一件事；做完以后先更新面板，再交给 `then`。`then` 返回要显示的错误。
    fn git_work<T: Send + 'static>(
        &mut self,
        work: Work<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<T, Error>, &mut Window, &mut Context<Self>) -> Option<String> + 'static,
    ) {
        let Some((repo, status)) = self.git.read(cx).ready().map(|(repo, status)| (repo.clone(), status.clone()))
        else {
            return;
        };
        if self.git.read(cx).busy() {
            return;
        }
        let (root, Work { what, can_stop, save, run }) = (repo.root.clone(), work);
        self.git.update(cx, |git, cx| git.begin(what, can_stop, cx));
        let cancel = Cancel::default();
        self.git_cancel = cancel.clone();
        cx.spawn_in(window, async move |this, cx| {
            if save && !Self::save_all(&this, cx).await {
                let _ = this.update(cx, |this, cx| this.git.update(cx, |git, cx| git.end(None, cx)));
                return;
            }
            let result = cx.background_spawn(async move { run(&repo, &status, &cancel) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.git.update(cx, |git, cx| git.end(None, cx));
                // 做的时候换了项目，后面的事就和现在这个无关了
                let same = this.git.read(cx).ready().is_some_and(|(repo, _)| repo.root == root);
                if same && let Some(error) = then(this, result, window, cx) {
                    this.git.update(cx, |git, cx| git.end(Some(error), cx));
                }
                this.refresh_files(cx);
                this.check_disk(false, window, cx);
            });
        })
        .detach();
    }

    pub(super) fn on_git(
        &mut self,
        panel: &Entity<GitPanel>,
        event: &GitEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            GitEvent::Init => self.git_init(window, cx),
            GitEvent::Allow => {
                if let State::NotAllowed(repo) = panel.read(cx).state().clone() {
                    self.git_allow(&repo, window, cx);
                }
            }
            GitEvent::Commit => self.git_commit(window, cx),
            GitEvent::Push => self.git_push(window, cx),
            GitEvent::Pull => self.git_pull(false, window, cx),
            GitEvent::Cancel => {
                let cancel = self.git_cancel.clone();
                cx.background_spawn(async move { cancel.cancel() }).detach();
            }
            GitEvent::AbortMerge => self.git_abort_merge(window, cx),
            GitEvent::Discard(file) => self.git_discard(file.clone(), window, cx),
            GitEvent::Show(file) => self.git_show(file.clone(), window, cx),
            GitEvent::Identity(name, email) => {
                let (name, email) = (name.clone(), email.clone());
                let run =
                    Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| repo.set_identity(&name, &email, cancel));
                let work = Work { what: Msg::GitWorking, can_stop: false, save: false, run };
                self.git_work(work, window, cx, |this, result, window, cx| {
                    if let Err(e) = result {
                        return Some(explain(&e));
                    }
                    this.git.update(cx, |git, cx| git.ask(None, window, cx));
                    // 刚才就是因为不知道是谁，才没有提交成
                    cx.defer_in(window, |this, window, cx| this.git_commit(window, cx));
                    None
                });
            }
            GitEvent::Connect(url) => {
                let url = url.clone();
                let run = Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| repo.connect(&url, cancel));
                let work = Work { what: Msg::GitWorking, can_stop: false, save: false, run };
                self.git_work(work, window, cx, |this, result, window, cx| {
                    if let Err(e) = result {
                        return Some(explain(&e));
                    }
                    this.git.update(cx, |git, cx| git.ask(None, window, cx));
                    None
                });
            }
        }
    }

    fn git_allow(&mut self, repo: &Repo, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.global_mut::<Session>().allow_git(&repo.root);
        self.report_state(result, window, cx);
        self.refresh_git(cx);
    }

    fn git_init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else { return };
        let kind = self.kind();
        self.git.update(cx, |git, cx| git.begin(Msg::GitWorking, false, cx));
        let work = cx.background_spawn(async move { git::init(&root, kind, &Cancel::default()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let error = result.as_ref().err().map(explain);
                this.git.update(cx, |git, cx| git.end(error, cx));
                // 刚建好的，里面没有别人的设置
                if let Ok(repo) = result {
                    this.git_allow(&repo, window, cx);
                }
                this.refresh_files(cx);
            });
        })
        .detach();
    }

    fn git_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.git.read(cx);
        let (chosen, message) = (panel.chosen(), panel.message(cx));
        let merging = panel.ready().is_some_and(|(_, status)| status.merging);
        if message.is_empty() || (chosen.is_empty() && !merging) {
            return;
        }
        let run = Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| {
            // 刚存过文件，再看一遍；用户没有见过的不提交
            let status = repo.status(cancel)?;
            let seen = |file: &File| status.merging || chosen.iter().any(|other| other.path == file.path);
            let files: Vec<_> = status.files.iter().filter(|file| seen(file)).cloned().collect();
            repo.commit(&files, &message, cancel)
        });
        let work = Work { what: Msg::GitCommitting, can_stop: false, save: true, run };
        self.git_work(work, window, cx, |this, result, window, cx| match result {
            Ok(()) => {
                this.git.update(cx, |git, cx| git.set_message("", window, cx));
                this.notify_user(NotificationType::Success, t(Msg::GitCommitted).to_owned(), window, cx);
                None
            }
            Err(Error::NoIdentity) => {
                this.git.update(cx, |git, cx| git.ask(Some(Form::Identity), window, cx));
                None
            }
            Err(e) => Some(explain(&e)),
        });
    }

    fn git_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let run = Box::new(|repo: &Repo, status: &Status, cancel: &Cancel| repo.push(status, cancel));
        let work = Work { what: Msg::GitPushing, can_stop: true, save: false, run };
        self.git_work(work, window, cx, |this, result, window, cx| match result {
            Ok(()) => {
                this.notify_user(NotificationType::Success, t(Msg::GitPushed).to_owned(), window, cx);
                None
            }
            Err(e) => Some(explain(&e)),
        });
    }

    fn git_pull(&mut self, merge: bool, window: &mut Window, cx: &mut Context<Self>) {
        let run = Box::new(move |repo: &Repo, status: &Status, cancel: &Cancel| repo.pull(status, merge, cancel));
        let work = Work { what: Msg::GitPulling, can_stop: true, save: true, run };
        self.git_work(work, window, cx, |this, result, window, cx| match result {
            Ok(new) => {
                let msg = if new { Msg::GitPulled } else { Msg::GitUpToDate };
                this.notify_user(NotificationType::Success, t(msg).to_owned(), window, cx);
                None
            }
            Err(Error::Diverged) => {
                this.ask_merge(window, cx);
                None
            }
            // 面板会说明正在合并、该怎么做
            Err(Error::Conflicts) => {
                if this.git.read(cx).message(cx).is_empty() {
                    this.git.update(cx, |git, cx| git.set_message(t(Msg::GitMergeMessage), window, cx));
                }
                None
            }
            Err(e) => Some(explain(&e)),
        });
    }

    fn ask_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Info,
            t(Msg::GitDiverged),
            Some(t(Msg::GitMergeDetail)),
            &[PromptButton::ok(t(Msg::GitMergeOk)), PromptButton::cancel(t(Msg::PromptCancel))],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update_in(cx, |this, window, cx| this.git_pull(true, window, cx));
            }
        })
        .detach();
    }

    fn git_abort_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            t(Msg::GitAbortAsk),
            Some(t(Msg::GitAbortDetail)),
            &[PromptButton::ok(t(Msg::GitAbort)), PromptButton::cancel(t(Msg::PromptCancel))],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let run = Box::new(|repo: &Repo, _: &Status, cancel: &Cancel| repo.abort_merge(cancel));
                // 先存好，没保存的修改才不会和恢复以后的内容混在一起
                let work = Work { what: Msg::GitWorking, can_stop: false, save: true, run };
                this.git_work(work, window, cx, |this, result, window, cx| {
                    if result.is_ok() && this.git.read(cx).message(cx) == t(Msg::GitMergeMessage) {
                        this.git.update(cx, |git, cx| git.set_message("", window, cx));
                    }
                    result.err().map(|e| explain(&e))
                });
            });
        })
        .detach();
    }

    fn git_discard(&mut self, file: File, window: &mut Window, cx: &mut Context<Self>) {
        let name = display_name(&file.path);
        // 新写的文件没有以前的样子可以恢复，移到回收站还能找回来
        let new = matches!(file.change, Change::Added | Change::Renamed);
        let detail = match file.change {
            Change::Added => Msg::GitDiscardNew,
            Change::Renamed => Msg::GitDiscardRenamed,
            _ => Msg::GitDiscardDetail,
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &fill(t(Msg::GitDiscardAsk), &[("name", &name)]),
            Some(t(detail)),
            &[PromptButton::ok(t(Msg::GitDiscardOk)), PromptButton::cancel(t(Msg::PromptCancel))],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let run = Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| {
                    repo.restore(&file, cancel)?;
                    let path = repo.root.join(&file.path);
                    if new && path.exists() {
                        trash::delete(&path).map_err(|e| Error::Git(e.to_string()))?;
                    }
                    Ok(new.then_some(path))
                });
                let work = Work { what: Msg::GitWorking, can_stop: false, save: true, run };
                this.git_work(work, window, cx, |this, result, window, cx| match result {
                    Ok(gone) => {
                        if let Some(tab) = gone.and_then(|path| this.find_open(&path, cx)) {
                            this.remove(&[tab], window, cx);
                        }
                        None
                    }
                    Err(e) => Some(explain(&e)),
                });
            });
        })
        .detach();
    }

    /// 打开着这个文件的标签；文件可能已经不在磁盘上。
    fn find_open(&self, path: &Path, cx: &App) -> Option<Entity<Tab>> {
        self.tabs.iter().find(|tab| tab.read(cx).path.as_deref() == Some(path) && !tab.read(cx).dirty()).cloned()
    }

    // ---- 对比 ----

    /// 看一个文件改了什么；有冲突的，直接打开到第一处冲突。
    fn git_show(&mut self, file: File, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.git.read(cx).ready().map(|(repo, _)| repo.clone()) else { return };
        let path = repo.root.join(&file.path);
        if file.change == Change::Conflict && path.exists() {
            let text = std::fs::read(&path).unwrap_or_default();
            let line = git::first_conflict(&String::from_utf8_lossy(&text));
            return self.go_to(path, line, window, cx);
        }
        match &self.diff {
            Some(diff) => {
                let id = diff.entity_id();
                self.dock.update(cx, |dock, cx| dock.select(id, cx));
            }
            None => {
                let diff = cx.new(|cx| DiffView::new(file.clone(), path, cx));
                self._subscriptions.push(cx.subscribe_in(&diff, window, Self::on_diff));
                self.diff = Some(diff.clone());
                self.place_aside(&diff, window, cx);
            }
        }
        self.load_diff(repo, file, cx);
    }

    fn on_diff(&mut self, diff: &Entity<DiffView>, event: &DiffEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            DiffEvent::Open(path, line) => self.go_to(path.clone(), Some(*line), window, cx),
            DiffEvent::Closed if self.diff.as_ref() == Some(diff) => self.diff = None,
            DiffEvent::Closed => {}
        }
    }

    /// 文件又变了，正在看的对比跟上。
    fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        let Some(diff) = &self.diff else { return };
        let Some((repo, status)) = self.git.read(cx).ready() else { return };
        let old = diff.read(cx).file();
        // 已经提交或者改回去的，和上次提交一样
        let now = status.files.iter().find(|file| file.path == old.path);
        let file = now.cloned().unwrap_or_else(|| File { path: old.path.clone(), old: None, change: Change::Modified });
        self.load_diff(repo.clone(), file, cx);
    }

    fn load_diff(&mut self, repo: Repo, file: File, cx: &mut Context<Self>) {
        let path = repo.root.join(&file.path);
        let work = cx.background_spawn({
            let file = file.clone();
            async move { repo.diff(&file, &Cancel::default()).map_err(|e| explain(&e)) }
        });
        // 换掉上一次的：旧的晚到了也不会盖住新的
        self.diff_task = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(diff) = &this.diff {
                    diff.update(cx, |diff, cx| diff.set(file, path, result, cx));
                }
            });
        });
    }
}
