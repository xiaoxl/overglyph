//! The Git panel and the diff panel. They only display things and collect the user's choices; the commands are run by
//! [`Workspace`](crate::workspace::Workspace).

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, fill, t};
use overglyph_git::diff::{Row, Tag};
use overglyph_git::{Branch, Change, File, Repo, Status, Version};

use crate::actions::{ShowGit, with_keys};
use crate::dock::{Panel, Zone};
use crate::sidebar::display_name;

/// The web page for creating a new repository on GitHub.
const NEW_REPO: &str = "https://github.com/new";

/// What the user wants to do in the Git panel.
pub enum GitEvent {
    /// Create a repository in the project folder.
    Init,
    /// Allow running Git in this repository.
    Allow,
    /// Commit the selected files.
    Commit,
    /// Push.
    Push,
    /// Pull.
    Pull,
    /// Stop what is being done.
    Cancel,
    /// Abort the merge.
    AbortMerge,
    /// Discard the changes to a file.
    Discard(File),
    /// Switch to this branch.
    Switch(Branch),
    /// Merge this branch into the current one.
    Merge(Branch),
    /// Delete this local branch.
    DeleteBranch(String),
    /// Clone the repository at this URL.
    Clone(String),
    /// Create a branch with this name and switch to it.
    NewBranch(String),
    /// Show what changed in a file.
    Show(File),
    /// The name and email of the committer.
    Identity(String, String),
    /// Connect to the remote repository at this URL.
    Connect(String),
}

/// How the project relates to Git.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    /// No folder is open.
    #[default]
    NoFolder,
    /// Not in a repository.
    NoRepo,
    /// The user hasn't allowed running Git in this repository yet.
    NotAllowed(Repo),
    /// It can't be shown; this is the reason.
    Failed(String),
    /// Ready to use.
    Ready(Repo, Status),
}

/// What the user has to fill in.
#[derive(Clone, Copy, PartialEq)]
pub enum Form {
    /// The committer.
    Identity,
    /// The URL of the remote repository.
    Remote,
    /// The name of a new branch.
    Branch,
    /// The URL of the repository to clone.
    Clone,
}

/// The Git panel.
pub struct GitPanel {
    focus: FocusHandle,
    state: State,
    message: Entity<TextareaState>,
    name: Entity<InputState>,
    email: Entity<InputState>,
    url: Entity<InputState>,
    branch: Entity<InputState>,
    form: Option<Form>,
    /// Files the user doesn't want to commit; newly appearing files are all included by default.
    left_out: HashSet<PathBuf>,
    /// What is being done, and whether it can be stopped.
    busy: Option<(Msg, bool)>,
    error: Option<SharedString>,
    /// A commit message that was put there for a merge, not written by the user.
    suggested: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<GitEvent> for GitPanel {}

impl GitPanel {
    /// No folder is open yet.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message =
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder(t(Msg::GitMessagePlaceholder)));
        let mut line = |msg| cx.new(|cx| InputState::new(window, cx).placeholder(t(msg)));
        let (name, email, url) = (line(Msg::GitName), line(Msg::GitEmail), line(Msg::GitUrl));
        let branch = line(Msg::GitBranchName);
        // Whether there is any text decides whether the button can be clicked.
        let changed = |cx: &mut Context<Self>, event: &InputEvent| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        };
        let mut subscriptions = vec![cx.subscribe(&message, move |this, _, event, cx| match event {
            // Ctrl+Enter commits, as in VS Code.
            InputEvent::PressEnter { secondary: true, .. } if this.can_commit(cx) => cx.emit(GitEvent::Commit),
            _ => changed(cx, event),
        })];
        let lines = [&name, &email, &url, &branch];
        subscriptions.extend(lines.map(|input| cx.subscribe(input, move |_, _, event, cx| changed(cx, event))));
        GitPanel {
            focus: cx.focus_handle(),
            state: State::default(),
            message,
            name,
            email,
            url,
            branch,
            form: None,
            left_out: HashSet::new(),
            busy: None,
            error: None,
            suggested: None,
            _subscriptions: subscriptions,
        }
    }

    /// The current state.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The repository and its status, only when ready to use.
    pub fn ready(&self) -> Option<(&Repo, &Status)> {
        match &self.state {
            State::Ready(repo, status) => Some((repo, status)),
            _ => None,
        }
    }

    /// Switches to a new state.
    pub fn set_state(&mut self, state: State, cx: &mut Context<Self>) {
        if self.state == state {
            return;
        }
        let root = |state: &State| match state {
            State::Ready(repo, _) | State::NotAllowed(repo) => Some(repo.root.clone()),
            _ => None,
        };
        if root(&self.state).is_some_and(|old| Some(old) != root(&state)) {
            self.left_out.clear();
            self.form = None;
            self.error = None;
        }
        self.state = state;
        if let State::Ready(_, status) = &self.state {
            self.left_out.retain(|path| status.files.iter().any(|file| file.path == *path));
        }
        cx.notify();
    }

    /// Something else is being done; nothing new can start.
    pub fn busy(&self) -> bool {
        self.busy.is_some()
    }

    /// Starts doing something.
    pub fn begin(&mut self, what: Msg, can_stop: bool, cx: &mut Context<Self>) {
        self.busy = Some((what, can_stop));
        self.error = None;
        cx.notify();
    }

    /// It is finished; gives the reason if it failed.
    pub fn end(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.busy = None;
        self.error = error.map(Into::into);
        cx.notify();
    }

    /// The reason it failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// What the user has to fill in; `None` hides the form.
    pub fn ask(&mut self, form: Option<Form>, window: &mut Window, cx: &mut Context<Self>) {
        self.form = form;
        let first = match form {
            Some(Form::Identity) => &self.name,
            Some(Form::Remote | Form::Clone) => &self.url,
            Some(Form::Branch) => &self.branch,
            None => return cx.notify(),
        };
        first.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// What the user is being asked to fill in.
    pub fn asking(&self) -> Option<Form> {
        self.form
    }

    /// The commit message as written.
    pub fn message(&self, cx: &App) -> String {
        self.message.read(cx).value().trim().to_owned()
    }

    /// Replaces the commit message.
    pub fn set_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    }

    /// Puts a message for the merge there, unless the user has written one.
    pub fn suggest_message(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.message(cx).is_empty() {
            self.set_message(&text, window, cx);
            self.suggested = Some(text);
        }
    }

    /// The merge was abandoned, so its message goes too.
    pub fn drop_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.suggested.take().is_some_and(|text| text.trim() == self.message(cx)) {
            self.set_message("", window, cx);
        }
    }

    /// The files to commit. During a merge they all have to be committed together.
    pub fn chosen(&self) -> Vec<File> {
        let Some((_, status)) = self.ready() else { return vec![] };
        status.files.iter().filter(|file| status.merging || !self.left_out.contains(&file.path)).cloned().collect()
    }

    /// Whether to commit this file.
    pub fn choose(&mut self, path: &Path, chosen: bool, cx: &mut Context<Self>) {
        if chosen {
            self.left_out.remove(path);
        } else {
            self.left_out.insert(path.to_owned());
        }
        cx.notify();
    }

    fn can_commit(&self, cx: &App) -> bool {
        let merging = self.ready().is_some_and(|(_, status)| status.merging);
        !self.busy() && (merging || !self.chosen().is_empty()) && !self.message(cx).is_empty()
    }

    /// Puts the cursor in the commit message.
    pub fn write_message(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |input, cx| input.focus(window, cx));
    }

    fn choose_all(&mut self, chosen: bool, cx: &mut Context<Self>) {
        self.left_out = match self.ready() {
            Some((_, status)) if !chosen => status.files.iter().map(|file| file.path.clone()).collect(),
            _ => HashSet::new(),
        };
        cx.notify();
    }

    /// A button that emits an event.
    fn button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        event: fn() -> GitEvent,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .small()
            .label(label)
            .disabled(self.busy())
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(event())))
    }

    /// The branch, how many commits it is ahead and behind, and pull and push.
    fn head(&self, status: &Status, cx: &mut Context<Self>) -> impl IntoElement {
        let counts = [("↑", status.ahead), ("↓", status.behind)];
        let counts: String = counts.iter().filter(|(_, n)| *n > 0).map(|(sign, n)| format!(" {sign}{n}")).collect();
        let branch = status.branch.clone().unwrap_or_else(|| t(Msg::GitDetached).to_owned());
        let switch = Button::new("git-branch").small().ghost().label(format!("{branch}{counts}")).dropdown_caret(true);
        let (branches, current, panel) = (status.branches.clone(), status.branch.clone(), cx.entity().downgrade());
        let switch = switch
            .tooltip(t(Msg::GitSwitch))
            .disabled(self.busy() || status.merging || status.empty)
            .dropdown_menu(move |menu, _, _| {
                let new = Self::new_branch_item(&panel);
                branches.iter().fold(menu.scrollable(true).item(new).separator(), |menu, branch| {
                    let (panel, to) = (panel.clone(), branch.clone());
                    let here = !branch.remote && current.as_ref() == Some(&branch.name);
                    let item = PopupMenuItem::new(branch.name.clone()).checked(here).on_click(move |_, _, cx| {
                        if !here {
                            let _ = panel.update(cx, |_, cx| cx.emit(GitEvent::Switch(to.clone())));
                        }
                    });
                    menu.item(item)
                })
            });
        let row = h_flex()
            .gap_1()
            .child(h_flex().flex_1().min_w_0().overflow_hidden().child(switch))
            .child(self.branch_menu(status, cx));
        if status.remote.is_none() {
            let connect = Button::new("git-remote").small().ghost().label(t(Msg::GitConnect)).disabled(self.busy());
            return row.child(connect.on_click(cx.listener(|this, _, window, cx| {
                let form = (this.form != Some(Form::Remote)).then_some(Form::Remote);
                this.ask(form, window, cx);
            })));
        }
        row.child(
            self.button("git-pull", t(Msg::GitPull), || GitEvent::Pull, cx).disabled(self.busy() || status.merging),
        )
        .child(
            self.button("git-push", t(Msg::GitPush), || GitEvent::Push, cx)
                .disabled(self.busy() || status.empty || status.merging),
        )
    }

    /// Everything else that can be done with branches.
    fn branch_menu(&self, status: &Status, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (current, panel) = (status.branch.clone(), cx.entity().downgrade());
        let here = |branch: &&Branch| branch.remote || current.as_ref() != Some(&branch.name);
        let others: Vec<_> = status.branches.iter().filter(here).cloned().collect();
        let locals: Vec<_> = others.iter().filter(|branch| !branch.remote).cloned().collect();
        Button::new("git-branches")
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .tooltip(t(Msg::GitBranches))
            .disabled(self.busy() || status.merging || status.empty)
            .dropdown_menu(move |menu, window, cx| {
                let list = |branches: &[Branch], event: fn(Branch) -> GitEvent| {
                    let (branches, panel) = (branches.to_vec(), panel.clone());
                    move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                        branches.iter().fold(menu.scrollable(true), |menu, branch| {
                            let (panel, branch) = (panel.clone(), branch.clone());
                            menu.item(PopupMenuItem::new(branch.name.clone()).on_click(move |_, _, cx| {
                                let _ = panel.update(cx, |_, cx| cx.emit(event(branch.clone())));
                            }))
                        })
                    }
                };
                let mut menu = menu.item(Self::new_branch_item(&panel));
                if !others.is_empty() {
                    menu = menu.submenu(t(Msg::GitMergeInto), window, cx, list(&others, GitEvent::Merge));
                }
                if !locals.is_empty() {
                    let delete = list(&locals, |branch| GitEvent::DeleteBranch(branch.name));
                    menu = menu.submenu(t(Msg::GitDeleteBranch), window, cx, delete);
                }
                menu
            })
    }

    fn new_branch_item(panel: &WeakEntity<Self>) -> PopupMenuItem {
        let panel = panel.clone();
        PopupMenuItem::new(t(Msg::GitNewBranch)).on_click(move |_, window, cx| {
            let _ = panel.update(cx, |this, cx| {
                this.branch.update(cx, |input, cx| input.set_value("", window, cx));
                this.ask(Some(Form::Branch), window, cx);
            });
        })
    }

    /// Asks for the address of a repository to clone.
    pub fn ask_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.url.update(cx, |input, cx| input.set_value("", window, cx));
        self.ask(Some(Form::Clone), window, cx);
    }

    fn form(&self, form: Form, cx: &mut Context<Self>) -> impl IntoElement {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let muted = cx.theme().muted_foreground;
        let (hint, inputs, values) = match form {
            Form::Identity => {
                (Msg::GitIdentityHint, vec![&self.name, &self.email], vec![value(&self.name), value(&self.email)])
            }
            Form::Branch => (Msg::GitBranchHint, vec![&self.branch], vec![value(&self.branch)]),
            Form::Clone => (Msg::GitCloneHint, vec![&self.url], vec![value(&self.url)]),
            Form::Remote => (Msg::GitRemoteHint, vec![&self.url], vec![value(&self.url)]),
        };
        let ready = !self.busy() && values.iter().all(|value| !value.is_empty());
        let ok = Button::new("git-form-ok").small().primary().label(t(Msg::GitFormOk)).disabled(!ready).on_click(
            cx.listener(move |_, _, _, cx| {
                cx.emit(match form {
                    Form::Identity => GitEvent::Identity(values[0].clone(), values[1].clone()),
                    Form::Remote => GitEvent::Connect(values[0].clone()),
                    Form::Clone => GitEvent::Clone(values[0].clone()),
                    Form::Branch => GitEvent::NewBranch(values[0].clone()),
                });
            }),
        );
        let cancel = Button::new("git-form-cancel").small().ghost().label(t(Msg::PromptCancel));
        let new = Button::new("git-new").small().link().label(t(Msg::GitNewRepo));
        v_flex()
            .gap_1()
            .child(div().text_xs().text_color(muted).child(t(hint)))
            .when(form == Form::Remote, |d| d.child(h_flex().child(new.on_click(|_, _, cx| cx.open_url(NEW_REPO)))))
            .children(inputs.into_iter().map(|input| Input::new(input).small()))
            .child(
                h_flex()
                    .gap_1()
                    .child(ok)
                    .child(cancel.on_click(cx.listener(|this, _, window, cx| this.ask(None, window, cx)))),
            )
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, status) = self.ready()?;
        let file = status.files.get(ix)?.clone();
        let (letter, color) = match file.change {
            Change::Modified => ("M", cx.theme().warning),
            Change::Added => ("A", cx.theme().success),
            Change::Deleted => ("D", cx.theme().danger),
            Change::Renamed => ("R", cx.theme().info),
            Change::Conflict => ("!", cx.theme().danger),
        };
        let folder = file.path.parent().map(|dir| dir.display().to_string()).unwrap_or_default();
        let group = SharedString::from(format!("git-row-{ix}"));
        let checkbox = Checkbox::new(("git-check", ix))
            .checked(status.merging || !self.left_out.contains(&file.path))
            .disabled(status.merging)
            .on_click(cx.listener({
                let path = file.path.clone();
                move |this, on: &bool, _, cx| this.choose(&path, *on, cx)
            }));
        let discard = Button::new(("git-discard", ix))
            .ghost()
            .xsmall()
            .icon(IconName::Undo)
            .tooltip(t(Msg::GitDiscard))
            .disabled(self.busy())
            .on_click(cx.listener({
                let file = file.clone();
                move |_, _, _, cx| cx.emit(GitEvent::Discard(file.clone()))
            }));
        let name = h_flex()
            .id(("git-file", ix))
            .flex_1()
            .min_w_0()
            .gap_1()
            .cursor_pointer()
            .child(
                div()
                    .flex_none()
                    .max_w_full()
                    .truncate()
                    .when(file.change == Change::Deleted, |d| d.line_through())
                    .child(display_name(&file.path)),
            )
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(cx.theme().muted_foreground).child(folder))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(GitEvent::Show(file.clone()))));
        let row = h_flex()
            .group(group.clone())
            .w_full()
            .h(px(26.))
            .px_2()
            .gap_1p5()
            .text_sm()
            .hover(|d| d.bg(cx.theme().muted))
            .child(checkbox)
            .child(name)
            // During a merge, discarding a single file would silently lose the changes from the other side.
            .when(!status.merging, |d| {
                d.child(div().flex_none().invisible().group_hover(group, |d| d.visible()).child(discard))
            })
            .child(div().flex_none().w(px(12.)).text_xs().text_color(color).child(letter));
        Some(row.into_any_element())
    }

    fn ready_view(&self, status: &Status, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let (all, chosen) = (status.files.len(), self.chosen().len());
        let label = if status.merging { t(Msg::GitCommitMerge) } else { t(Msg::GitCommit) };
        let commit = self
            .button("git-commit", label, || GitEvent::Commit, cx)
            .primary()
            .disabled(!self.can_commit(cx))
            .tooltip("Ctrl+Enter");
        let merging = status.merging.then(|| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(cx.theme().warning).child(t(Msg::GitMerging)))
                .child(h_flex().child(self.button("git-abort", t(Msg::GitAbort), || GitEvent::AbortMerge, cx)))
        });
        let form = self.form.map(|form| self.form(form, cx).into_any_element());
        let top = v_flex()
            .flex_none()
            .p_2()
            .gap_2()
            .child(self.head(status, cx))
            .children(self.progress(cx))
            .children(merging)
            .children(form)
            .child(Textarea::new(&self.message).small())
            .child(commit.w_full());
        let list = if all == 0 {
            div().p_2().text_sm().text_color(muted).child(t(Msg::GitClean)).into_any_element()
        } else {
            let rows = cx.processor(|this, range: Range<usize>, _, cx| {
                range.filter_map(|ix| this.row(ix, cx)).collect::<Vec<_>>()
            });
            let every = Checkbox::new("git-all")
                .checked(chosen == all)
                .disabled(status.merging)
                .on_click(cx.listener(|this, on: &bool, _, cx| this.choose_all(*on, cx)));
            let count = fill(t(Msg::GitChosen), &[("n", &chosen), ("all", &all)]);
            v_flex()
                .flex_1()
                .min_h_0()
                .child(
                    h_flex()
                        .flex_none()
                        .px_2()
                        .pb_1()
                        .gap_1p5()
                        .child(every)
                        .child(div().text_xs().text_color(muted).child(count)),
                )
                .child(uniform_list("git-files", all, rows).flex_1().min_h_0())
                .into_any_element()
        };
        v_flex().size_full().child(top).child(list).into_any_element()
    }

    /// What is being done, or why it failed.
    fn progress(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some((what, can_stop)) = self.busy {
            let stop = Button::new("git-stop").xsmall().ghost().label(t(Msg::PromptCancel));
            let stop = stop.on_click(cx.listener(|_, _, _, cx| cx.emit(GitEvent::Cancel)));
            let row = h_flex().gap_1().text_xs().text_color(cx.theme().muted_foreground).child(t(what));
            return Some(row.when(can_stop, |d| d.child(stop)).into_any_element());
        }
        let error = self.error.clone()?;
        Some(div().text_xs().text_color(cx.theme().danger).child(error).into_any_element())
    }
}

impl Focusable for GitPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for GitPanel {
    const ZONE: Zone = Zone::Side;

    fn title(&self) -> SharedString {
        "Git".into()
    }

    fn icon(&self) -> Option<Icon> {
        Some(Icon::empty().path("icons/git-branch.svg"))
    }

    fn count(&self) -> usize {
        self.ready().map_or(0, |(_, status)| status.files.len())
    }

    fn tip(&self, cx: &App) -> SharedString {
        with_keys("Git", &ShowGit, cx)
    }

    fn closable(&self) -> bool {
        false
    }
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let form = self.form.filter(|form| *form == Form::Clone);
        let clone = Button::new("git-clone").small().label(t(Msg::GitClone)).disabled(self.busy());
        let clone = clone.on_click(cx.listener(|this, _, window, cx| this.ask_clone(window, cx)));
        // Without a repository here, the user may want one from elsewhere
        let clone = (form.is_none() && matches!(self.state, State::NoFolder | State::NoRepo)).then_some(clone);
        let form = form.map(|form| self.form(form, cx).into_any_element());
        let progress = self.progress(cx);
        let say = |text: String, button: Option<Button>| {
            let buttons = button.map(|button| button.primary()).into_iter().chain(clone);
            v_flex()
                .p_3()
                .gap_2()
                .text_sm()
                .child(div().text_color(muted).child(text))
                .child(h_flex().flex_wrap().gap_2().children(buttons))
                .children(form)
                .children(progress)
                .into_any_element()
        };
        let content = match self.state.clone() {
            State::NoFolder => say(t(Msg::FilesEmpty).to_owned(), None),
            State::NoRepo => {
                let button = self.button("git-init", t(Msg::GitInit), || GitEvent::Init, cx);
                say(t(Msg::GitNoRepo).to_owned(), Some(button))
            }
            State::NotAllowed(repo) => {
                let button = self.button("git-allow", t(Msg::GitAllow), || GitEvent::Allow, cx);
                say(fill(t(Msg::GitNotAllowed), &[("path", &repo.root.display())]), Some(button))
            }
            State::Failed(why) => say(why, None),
            State::Ready(_, status) => self.ready_view(&status, cx),
        };
        v_flex().size_full().track_focus(&self.focus).child(content)
    }
}

/// The local date and time.
fn date(seconds: i64) -> String {
    let time = jiff::Timestamp::from_second(seconds).unwrap_or_default();
    time.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M").to_string()
}

/// What the diff panel reports.
pub enum DiffEvent {
    /// Go to this line (from 0) in the text.
    Open(PathBuf, usize),
    /// Show or hide the list of earlier versions.
    List(bool),
    /// Compare with this version from now on.
    Compare(Version),
    /// Bring back this version.
    Restore(Version),
    /// The user closed the panel.
    Closed,
}

/// What changed in a file compared with the last commit or an earlier version. Read-only.
pub struct DiffView {
    focus: FocusHandle,
    file: File,
    /// The location on disk.
    path: PathBuf,
    rows: Vec<Row>,
    /// The earlier version it is compared with; `None` is the last commit.
    version: Option<Version>,
    /// The earlier versions, while they are listed.
    history: Option<Vec<Version>>,
    /// A sentence to show when there is no content to display.
    note: Option<SharedString>,
    list: ListState,
}

impl EventEmitter<DiffEvent> for DiffView {}

impl DiffView {
    /// Empty until [`DiffView::set`] provides the content.
    pub fn new(file: File, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        DiffView { focus: cx.focus_handle(), file, path, rows: vec![], version: None, history: None, note: None, list }
    }

    /// Which file is being shown.
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Which version it is compared with; `None` is the last commit.
    pub fn version(&self) -> Option<&Version> {
        self.version.as_ref()
    }

    /// Compares with another version from now on.
    pub fn compare(&mut self, version: Option<Version>, cx: &mut Context<Self>) {
        self.version = version;
        cx.notify();
    }

    /// The earlier versions being listed.
    pub fn history(&self) -> Option<&[Version]> {
        self.history.as_deref()
    }

    /// Replaces the list of earlier versions; `None` hides it.
    pub fn set_history(&mut self, history: Option<Vec<Version>>, cx: &mut Context<Self>) {
        self.history = history;
        cx.notify();
    }

    /// The content being shown.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Replaces the content; if it is still the same file, the position is kept.
    pub fn set(&mut self, file: File, path: PathBuf, result: Result<Option<Vec<Row>>, String>, cx: &mut Context<Self>) {
        let same = self.path == path;
        (self.file, self.path) = (file, path);
        let (rows, note) = match result {
            Ok(Some(rows)) if rows.is_empty() => {
                let same = if self.version.is_some() { Msg::GitDiffSameVersion } else { Msg::GitDiffSame };
                (rows, Some(t(same).into()))
            }
            Ok(Some(rows)) => (rows, None),
            Ok(None) => (vec![], Some(t(Msg::GitDiffBinary).into())),
            Err(why) => (vec![], Some(why.into())),
        };
        if same && rows == self.rows && note == self.note {
            return cx.notify();
        }
        let top = self.list.logical_scroll_top();
        self.list.reset(rows.len());
        if same {
            self.list.scroll_to(top);
        }
        (self.rows, self.note) = (rows, note);
        cx.notify();
    }

    /// What it is compared with, and the buttons.
    fn head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let what = match &self.version {
            Some(version) => {
                fill(t(Msg::GitComparedVersion), &[("time", &date(version.time)), ("subject", &version.subject)])
            }
            None => t(Msg::GitComparedCommit).to_owned(),
        };
        let listing = self.history.is_some();
        let list = Button::new("diff-history").xsmall().ghost().label(t(Msg::GitHistory)).selected(listing);
        let restore = self.version.clone().map(|version| {
            let restore = Button::new("diff-restore").xsmall().ghost().label(t(Msg::GitRestore));
            restore
                .tooltip(t(Msg::GitRestoreTip))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(DiffEvent::Restore(version.clone()))))
        });
        h_flex()
            .flex_none()
            .h(px(28.))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(cx.theme().muted_foreground).child(what))
            .children(restore)
            .child(list.on_click(cx.listener(move |_, _, _, cx| cx.emit(DiffEvent::List(!listing)))))
    }

    /// The list of earlier versions.
    fn versions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        /// More than this many scroll.
        const SHOWN: usize = 8;
        let count = self.history.as_ref()?.len();
        let muted = cx.theme().muted_foreground;
        if count == 0 {
            return Some(div().p_2().text_xs().text_color(muted).child(t(Msg::GitNoHistory)).into_any_element());
        }
        let rows = cx.processor(|this, range: Range<usize>, _, cx| {
            range.filter_map(|ix| this.version_row(ix, cx)).collect::<Vec<_>>()
        });
        let list = uniform_list("diff-versions", count, rows).size_full();
        let list = div().flex_none().h(px(24. * count.min(SHOWN) as f32 + 1.)).child(list);
        Some(list.border_b_1().border_color(cx.theme().border).into_any_element())
    }

    fn version_row(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let version = self.history.as_ref()?.get(ix)?.clone();
        let muted = cx.theme().muted_foreground;
        let chosen = self.version.as_ref().map_or(ix == 0, |chosen| chosen.id == version.id);
        let row = h_flex()
            .id(("diff-version", ix))
            .w_full()
            .h(px(24.))
            .px_2()
            .gap_2()
            .text_xs()
            .cursor_pointer()
            .hover(|d| d.bg(cx.theme().muted))
            .when(chosen, |d| d.bg(cx.theme().accent))
            .child(div().flex_none().text_color(muted).child(date(version.time)))
            .child(div().flex_1().min_w_0().truncate().child(version.subject.clone()))
            .child(div().flex_none().max_w(px(120.)).truncate().text_color(muted).child(version.author.clone()));
        let row = row.on_click(cx.listener(move |_, _, _, cx| cx.emit(DiffEvent::Compare(version.clone()))));
        Some(row.into_any_element())
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        match &self.rows[ix] {
            Row::Gap(n) => div()
                .px_3()
                .py_0p5()
                .my_1()
                .bg(cx.theme().muted)
                .text_xs()
                .text_color(muted)
                .child(fill(t(Msg::GitDiffGap), &[("n", n)]))
                .into_any_element(),
            Row::Line { number, text, marks } => {
                let highlights = marks.iter().filter_map(|(range, tag)| {
                    let style = match tag {
                        Tag::Same => return None,
                        Tag::Added => HighlightStyle {
                            background_color: Some(cx.theme().success.opacity(0.22)),
                            ..Default::default()
                        },
                        Tag::Removed => HighlightStyle {
                            background_color: Some(cx.theme().danger.opacity(0.18)),
                            strikethrough: Some(StrikethroughStyle {
                                thickness: px(1.),
                                color: Some(cx.theme().danger),
                            }),
                            ..Default::default()
                        },
                    };
                    Some((range.clone(), style))
                });
                let content = StyledText::new(text.clone()).with_highlights(highlights.collect::<Vec<_>>());
                // Blank lines count as changes too; show them as a small block of color.
                let blank = text.is_empty() && number.is_none();
                let row = h_flex()
                    .id(ix)
                    .items_start()
                    .px_2()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(36.))
                            .text_right()
                            .text_color(muted)
                            .children(number.map(|n| (n + 1).to_string())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(20.))
                            .when(blank, |d| d.bg(cx.theme().danger.opacity(0.18)))
                            .child(content),
                    );
                match *number {
                    Some(line) => {
                        let path = self.path.clone();
                        row.cursor_pointer()
                            .hover(|d| d.bg(cx.theme().muted.opacity(0.5)))
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(DiffEvent::Open(path.clone(), line))))
                            .into_any_element()
                    }
                    None => row.into_any_element(),
                }
            }
        }
    }
}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for DiffView {
    const ZONE: Zone = Zone::Preview;

    fn title(&self) -> SharedString {
        fill(t(Msg::GitDiffTitle), &[("name", &display_name(&self.path))]).into()
    }

    fn on_closed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DiffEvent::Closed);
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = v_flex().size_full().track_focus(&self.focus).child(self.head(cx)).children(self.versions(cx));
        if let Some(note) = &self.note {
            return base.child(div().p_3().text_sm().text_color(cx.theme().muted_foreground).child(note.clone()));
        }
        let rows = cx.processor(|this, ix: usize, _, cx| this.row(ix, cx));
        base.child(
            v_flex()
                .flex_1()
                .min_h_0()
                .py_1()
                .text_size(cx.theme().mono_font_size)
                .font_family(cx.theme().mono_font_family.clone())
                .child(list(self.list.clone(), rows).flex_1().min_h_0()),
        )
    }
}
