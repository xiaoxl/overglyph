//! Runs Git commands and keeps the panel, the status bar and the open files up to date.

use overglyph_git::{self as git, Branch, Change, Error, File, Repo, Status, Version};

use super::*;
use crate::editor::Commit;
use crate::git::{DiffEvent, DiffView, Form, GitEvent, GitPanel, State};

/// Checks how the folder relates to Git. `allowed` tells which repositories the user has allowed.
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

/// The reason, as shown to the user.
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
        Error::Exists(path) => fill(t(Msg::GitExists), &[("path", &path.display())]),
        Error::WouldOverwrite => t(Msg::GitWouldOverwrite).to_owned(),
        Error::Git(why) => why.clone(),
    }
}

/// A command to run in the background.
type Run<T> = dyn FnOnce(&Repo, &Status, &Cancel) -> Result<T, Error> + Send;

/// A piece of work to run.
struct Work<T> {
    /// The description shown in the panel.
    what: Msg,
    /// Whether the user can stop it midway.
    can_stop: bool,
    /// Save the open files first.
    save: bool,
    run: Box<Run<T>>,
}

impl Workspace {
    /// The Git panel.
    pub fn git_panel(&self) -> &Entity<GitPanel> {
        &self.git
    }

    /// The diff panel.
    pub fn diff(&self) -> Option<&Entity<DiffView>> {
        self.diff.as_ref()
    }

    /// Checks for changes again in the background. If asked while already checking, checks once more afterwards.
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
                // The project may have changed in the meantime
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

    /// Marks the lines in open files that differ from the last commit. The old content is only read again after the
    /// commit changes.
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
            // Record which commit first, so this doesn't start again while reading
            tab.update(cx, |tab, cx| tab.set_committed(commit.clone(), None, cx));
            let Some((repo, commit)) = ready.as_ref().map(|(repo, _)| repo.clone()).zip(commit) else { continue };
            let Some(path) = commit.path.clone() else { continue };
            // Files not tracked by Git (such as those in `out`) can't be read, so they get no marks
            let text = cx.background_spawn(async move { repo.committed(&path, &Cancel::default()).ok().flatten() });
            cx.spawn(async move |_, cx| {
                let text = text.await;
                cx.update(|cx| {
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

    /// Opens the Git panel.
    pub(super) fn show_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.git.entity_id();
        self.dock.update(cx, |dock, cx| dock.select(panel, cx));
        if self.git.read(cx).ready().is_some() {
            self.git.update(cx, |git, cx| git.write_message(window, cx));
        }
        self.refresh_git(cx);
    }

    /// The branch in the status bar; click to open the panel.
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

    /// Runs a piece of work; when it is done, updates the panel first and then passes the result to `then`. `then`
    /// returns the error to show.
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
                // If the project changed in the meantime, the rest has nothing to do with the current one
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
            GitEvent::Switch(branch) => self.git_switch(branch.clone(), window, cx),
            GitEvent::Merge(branch) => self.git_merge(branch.clone(), window, cx),
            GitEvent::DeleteBranch(name) => self.git_delete_branch(name.clone(), window, cx),
            GitEvent::Clone(url) => self.ask_clone_place(url.clone(), window, cx),
            GitEvent::NewBranch(name) => self.git_new_branch(name.clone(), window, cx),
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
                    // The commit failed only because the author was unknown
                    if std::mem::take(&mut this.git_commit_waits) {
                        cx.defer_in(window, |this, window, cx| this.git_commit(window, cx));
                    }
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
                // Just created, so it contains no settings from anyone else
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
            // Files were just saved, so check again; don't commit anything the user has not seen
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
                this.git_commit_waits = true;
                this.git.update(cx, |git, cx| git.ask(Some(Form::Identity), window, cx));
                None
            }
            Err(e) => Some(explain(&e)),
        });
    }

    fn git_switch(&mut self, branch: Branch, window: &mut Window, cx: &mut Context<Self>) {
        let run = Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| {
            repo.switch(&branch, cancel).map(|()| repo.root.clone())
        });
        let work = Work { what: Msg::GitWorking, can_stop: false, save: true, run };
        self.git_work(work, window, cx, |this, result, window, cx| match result {
            Ok(root) => {
                // Files that this branch doesn't have; an auto-save must not bring them back
                let gone = |tab: &Tab| {
                    let path = tab.path.as_ref().filter(|path| path.starts_with(&root) && !path.exists());
                    path.is_some() && tab.stamp.is_some() && !tab.dirty()
                };
                let gone: Vec<_> = this.tabs.iter().filter(|tab| gone(tab.read(cx))).cloned().collect();
                this.remove(&gone, window, cx);
                None
            }
            Err(e) => Some(explain(&e)),
        });
    }

    fn git_new_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let run = Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| repo.create_branch(&name, cancel));
        let work = Work { what: Msg::GitWorking, can_stop: false, save: false, run };
        self.git_work(work, window, cx, |this, result, window, cx| {
            if let Err(e) = result {
                return Some(explain(&e));
            }
            this.git.update(cx, |git, cx| git.ask(None, window, cx));
            None
        });
    }

    fn git_merge(&mut self, branch: Branch, window: &mut Window, cx: &mut Context<Self>) {
        let name = branch.name.clone();
        let run = Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| repo.merge(&branch, cancel));
        let work = Work { what: Msg::GitWorking, can_stop: false, save: true, run };
        self.git_work(work, window, cx, move |this, result, window, cx| match result {
            Ok(new) => {
                let msg = if new { Msg::GitMerged } else { Msg::GitNothingToMerge };
                this.notify_user(NotificationType::Success, fill(t(msg), &[("name", &name)]), window, cx);
                None
            }
            Err(Error::NoIdentity) => {
                this.git_commit_waits = false;
                this.git.update(cx, |git, cx| git.ask(Some(Form::Identity), window, cx));
                None
            }
            // The panel explains what to do
            Err(Error::Conflicts) => {
                let message = fill(t(Msg::GitMergeBranchMessage), &[("name", &name)]);
                this.git.update(cx, |git, cx| git.suggest_message(message, window, cx));
                None
            }
            Err(e) => Some(explain(&e)),
        });
    }

    /// Asks first, and says so if commits would be lost.
    fn git_delete_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let run = {
            let name = name.clone();
            Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| repo.only_in(&name, cancel))
        };
        let work = Work { what: Msg::GitWorking, can_stop: false, save: false, run };
        self.git_work(work, window, cx, |_, result, window, cx| {
            let lost = match result {
                Ok(lost) => lost,
                Err(e) => return Some(explain(&e)),
            };
            let detail = match lost {
                0 => t(Msg::GitDeleteSafe).to_owned(),
                n => fill(t(Msg::GitDeleteLost), &[("n", &n)]),
            };
            let answer = window.prompt(
                if lost > 0 { PromptLevel::Warning } else { PromptLevel::Info },
                &fill(t(Msg::GitDeleteAsk), &[("name", &name)]),
                Some(&detail),
                &[PromptButton::ok(t(Msg::GitDeleteOk)), PromptButton::cancel(t(Msg::PromptCancel))],
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                if answer.await != Ok(0) {
                    return;
                }
                let _ = this.update_in(cx, |this, window, cx| {
                    let run = {
                        let name = name.clone();
                        Box::new(move |repo: &Repo, _: &Status, cancel: &Cancel| {
                            // Commits may have been added while the question was open
                            match repo.only_in(&name, cancel)? > lost {
                                true => Ok(None),
                                false => repo.delete_branch(&name, cancel).map(Some),
                            }
                        })
                    };
                    let work = Work { what: Msg::GitWorking, can_stop: false, save: false, run };
                    this.git_work(work, window, cx, move |this, result, window, cx| {
                        match result {
                            Ok(Some(id)) => {
                                let text = fill(t(Msg::GitDeleted), &[("name", &name), ("id", &id)]);
                                this.notify_user(NotificationType::Success, text, window, cx);
                            }
                            Ok(None) => {
                                cx.defer_in(window, |this, window, cx| this.git_delete_branch(name, window, cx));
                            }
                            Err(e) => return Some(explain(&e)),
                        }
                        None
                    });
                });
            })
            .detach();
            None
        });
    }

    /// Asks for the address of a repository in the panel.
    pub(super) fn ask_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.git.entity_id();
        self.dock.update(cx, |dock, cx| dock.select(panel, cx));
        self.git.update(cx, |git, cx| git.ask_clone(window, cx));
    }

    /// Asks which folder to put the clone in.
    fn ask_clone_place(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        // People copy the whole command from web pages
        let url = url.strip_prefix("git clone ").unwrap_or(&url).trim().to_owned();
        if git::clone_name(&url).is_none() {
            return self.git.update(cx, |git, cx| git.end(Some(t(Msg::GitNoAddress).to_owned()), cx));
        }
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t(Msg::GitCloneHere).into()),
        };
        let answer = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(Ok(Some(paths))) => {
                    if let Some(parent) = paths.into_iter().next() {
                        this.git_clone(url, parent, window, cx);
                    }
                }
                Ok(Err(e)) => this.dialog_failed(&e, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Clones into a new folder in `parent` and opens it.
    fn git_clone(&mut self, url: String, parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.git.read(cx).busy() {
            return;
        }
        self.git.update(cx, |git, cx| git.begin(Msg::GitCloning, true, cx));
        let cancel = Cancel::default();
        self.git_cancel = cancel.clone();
        let work = cx.background_spawn(async move { git::clone(&url, &parent, &cancel) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.git.update(cx, |git, cx| git.end(result.as_ref().err().map(explain), cx));
                let Ok(repo) = result else { return };
                this.git.update(cx, |git, cx| git.ask(None, window, cx));
                // Git wrote the settings of a clone itself, so they contain nothing from anyone else
                let allowed = cx.global_mut::<Session>().allow_git(&repo.root);
                this.report_state(allowed, window, cx);
                this.open_folder(repo.root, window, cx).detach();
            });
        })
        .detach();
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
            // The panel explains that a merge is in progress and what to do
            Err(Error::Conflicts) => {
                let message = t(Msg::GitMergeMessage).to_owned();
                this.git.update(cx, |git, cx| git.suggest_message(message, window, cx));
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
                // Save first, so unsaved changes don't get mixed up with the restored content
                let work = Work { what: Msg::GitWorking, can_stop: false, save: true, run };
                this.git_work(work, window, cx, |this, result, window, cx| {
                    if result.is_ok() {
                        this.git.update(cx, |git, cx| git.drop_suggestion(window, cx));
                    }
                    result.err().map(|e| explain(&e))
                });
            });
        })
        .detach();
    }

    fn git_discard(&mut self, file: File, window: &mut Window, cx: &mut Context<Self>) {
        let name = display_name(&file.path);
        // A new file has no earlier version to restore; in the trash it can still be recovered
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

    /// The tab that has this file open; the file may no longer be on disk.
    fn find_open(&self, path: &Path, cx: &App) -> Option<Entity<Tab>> {
        self.tabs.iter().find(|tab| tab.read(cx).path.as_deref() == Some(path) && !tab.read(cx).dirty()).cloned()
    }

    // ---- Diff ----

    /// Shows what changed in a file; one with conflicts is opened directly at the first conflict.
    fn git_show(&mut self, file: File, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.git.read(cx).ready().map(|(repo, _)| repo.clone()) else { return };
        let path = repo.root.join(&file.path);
        if file.change == Change::Conflict && path.exists() {
            let text = std::fs::read(&path).unwrap_or_default();
            let line = git::first_conflict(&String::from_utf8_lossy(&text));
            return self.go_to(path, line, window, cx);
        }
        match self.diff.clone() {
            Some(diff) => {
                let id = diff.entity_id();
                self.dock.update(cx, |dock, cx| dock.select(id, cx));
                diff.update(cx, |diff, cx| {
                    if diff.file().path != file.path {
                        diff.compare(None, cx);
                    }
                });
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

    /// Lists the earlier versions of the file being edited.
    pub(super) fn show_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((repo, status)) = self.git.read(cx).ready() else {
            // The panel says what is missing
            return self.show_git(window, cx);
        };
        let path = self.active.as_ref().and_then(|tab| tab.read(cx).path.clone());
        let Some(path) = path.and_then(|path| path.strip_prefix(&repo.root).ok().map(Path::to_owned)) else {
            return self.notify_user(NotificationType::Info, t(Msg::GitNotInRepo).to_owned(), window, cx);
        };
        let changed = status.files.iter().find(|file| file.path == path && file.change != Change::Conflict);
        let file = changed.cloned().unwrap_or(File { path, old: None, change: Change::Modified });
        self.git_show(file, window, cx);
        if let Some(diff) = self.diff.clone() {
            self.on_diff(&diff, &DiffEvent::List(true), window, cx);
        }
    }

    /// Puts an earlier version into the editor as an edit, so that it can be undone like any other.
    fn restore_version(&mut self, version: Version, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.git.read(cx).ready().map(|(repo, _)| repo.clone()) else { return };
        let opened = self.open(vec![path.clone()], false, window, cx);
        let text = cx.background_spawn(async move { repo.at(&version, &Cancel::default()) });
        cx.spawn_in(window, async move |this, cx| {
            opened.await;
            let text = text.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let text = match text {
                    Ok(Some(text)) => text,
                    Ok(None) => {
                        let why = t(Msg::GitDiffBinary).to_owned();
                        return this.notify_user(NotificationType::Error, why, window, cx);
                    }
                    Err(e) => return this.notify_user(NotificationType::Error, explain(&e), window, cx),
                };
                let Some(tab) = this.find(&path, cx).filter(|tab| !tab.read(cx).locked()) else { return };
                let editor = tab.read(cx).editor.clone();
                this.in_window_of(&tab, window, cx, |window, cx| {
                    editor.update(cx, |e, cx| {
                        let (range, text) = replacement(&e.text().to_string(), &text);
                        if !range.is_empty() || !text.is_empty() {
                            e.set_selected_range(range, cx);
                            e.replace(text.to_owned(), window, cx);
                        }
                    })
                });
                this.notify_user(NotificationType::Success, t(Msg::GitRestored).to_owned(), window, cx);
            });
        })
        .detach();
    }

    fn on_diff(&mut self, diff: &Entity<DiffView>, event: &DiffEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            DiffEvent::Open(path, line) => self.go_to(path.clone(), Some(*line), window, cx),
            DiffEvent::List(false) => diff.update(cx, |diff, cx| diff.set_history(None, cx)),
            DiffEvent::List(true) => {
                let Some(repo) = self.git.read(cx).ready().map(|(repo, _)| repo.clone()) else { return };
                let path = diff.read(cx).file().path.clone();
                self.load_history(repo, path, cx);
            }
            DiffEvent::Compare(version) => {
                diff.update(cx, |diff, cx| diff.compare(Some(version.clone()), cx));
                self.refresh_diff(cx);
            }
            DiffEvent::Restore(version) => {
                let Some(repo) = self.git.read(cx).ready().map(|(repo, _)| repo.clone()) else { return };
                let path = repo.root.join(&diff.read(cx).file().path);
                self.restore_version(version.clone(), path, window, cx);
            }
            DiffEvent::Closed if self.diff.as_ref() == Some(diff) => self.diff = None,
            DiffEvent::Closed => {}
        }
    }

    /// The file changed again; the diff being viewed follows.
    fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        let Some(diff) = &self.diff else { return };
        let Some((repo, status)) = self.git.read(cx).ready() else { return };
        let old = diff.read(cx).file();
        // Committed or changed back, so the same as the last commit
        let now = status.files.iter().find(|file| file.path == old.path);
        let file = now.cloned().unwrap_or_else(|| File { path: old.path.clone(), old: None, change: Change::Modified });
        self.load_diff(repo.clone(), file, cx);
    }

    /// Lists the versions of this file.
    fn load_history(&mut self, repo: Repo, path: PathBuf, cx: &mut Context<Self>) {
        let work = cx.background_spawn({
            let path = path.clone();
            async move { repo.history(&path, &Cancel::default()).unwrap_or_default() }
        });
        self.history_task = cx.spawn(async move |this, cx| {
            let versions = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(diff) = this.diff.as_ref().filter(|diff| diff.read(cx).file().path == path) {
                    diff.update(cx, |diff, cx| diff.set_history(Some(versions), cx));
                }
            });
        });
    }

    fn load_diff(&mut self, repo: Repo, file: File, cx: &mut Context<Self>) {
        let path = repo.root.join(&file.path);
        let version = self.diff.as_ref().and_then(|diff| diff.read(cx).version().cloned());
        if self.diff.as_ref().is_some_and(|diff| diff.read(cx).history().is_some()) {
            self.load_history(repo.clone(), file.path.clone(), cx);
        }
        let work = cx.background_spawn({
            let file = file.clone();
            async move {
                let cancel = Cancel::default();
                let rows = match version {
                    Some(version) => repo.since(&version, &file.path, &cancel),
                    None => repo.diff(&file, &cancel),
                };
                rows.map_err(|e| explain(&e))
            }
        });
        // Replaces the previous task, so a late old result can't overwrite the new one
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

/// The smallest edit that turns `old` into `new`: what to replace, and with what.
fn replacement<'a>(old: &str, new: &'a str) -> (std::ops::Range<usize>, &'a str) {
    let common = |pairs: &mut dyn Iterator<Item = (char, char)>| -> usize {
        pairs.take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum()
    };
    let start = common(&mut old.chars().zip(new.chars()));
    let end = common(&mut old[start..].chars().rev().zip(new[start..].chars().rev()));
    (start..old.len() - end, &new[start..new.len() - end])
}

#[cfg(test)]
mod tests {
    use super::replacement;

    #[test]
    fn replaces_only_what_differs() {
        for (old, new) in [("一二三", "一2三"), ("aaa", "aa"), ("", "x"), ("same", "same"), ("ab", "")] {
            let (range, text) = replacement(old, new);
            assert_eq!([&old[..range.start], text, &old[range.end..]].concat(), new);
        }
        assert_eq!(replacement("一二三", "一2三"), (3..6, "2"));
    }
}
