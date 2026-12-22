//! Git 面板和对比面板。只管显示和收集用户的选择，命令由 [`Workspace`](crate::workspace::Workspace) 运行。

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dock::{BasePanel, Panel, PanelControl, PanelEvent};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, fill, t};
use overglyph_git::diff::{Row, Tag};
use overglyph_git::{Change, File, Repo, Status};

use crate::sidebar::display_name;

/// 在 GitHub 上新建仓库的网页。
const NEW_REPO: &str = "https://github.com/new";

/// 用户在 Git 面板里要做的事。
pub enum GitEvent {
    /// 在项目文件夹里新建仓库。
    Init,
    /// 允许在这个仓库里运行 Git。
    Allow,
    /// 提交选中的文件。
    Commit,
    /// 推送。
    Push,
    /// 拉取。
    Pull,
    /// 停止正在做的事。
    Cancel,
    /// 不合并了。
    AbortMerge,
    /// 放弃一个文件的修改。
    Discard(File),
    /// 看一个文件改了什么。
    Show(File),
    /// 提交的人的名字和邮箱。
    Identity(String, String),
    /// 连接这个网址的远程仓库。
    Connect(String),
}

/// 项目和 Git 的关系。
#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    /// 没有打开文件夹。
    #[default]
    NoFolder,
    /// 不在仓库里。
    NoRepo,
    /// 用户还没有允许在这个仓库里运行 Git。
    NotAllowed(Repo),
    /// 看不了，这是原因。
    Failed(String),
    /// 可以用。
    Ready(Repo, Status),
}

/// 要用户填的东西。
#[derive(Clone, Copy, PartialEq)]
pub enum Form {
    /// 提交的人。
    Identity,
    /// 远程仓库的网址。
    Remote,
}

/// Git 面板。
pub struct GitPanel {
    focus: FocusHandle,
    state: State,
    message: Entity<TextareaState>,
    name: Entity<InputState>,
    email: Entity<InputState>,
    url: Entity<InputState>,
    form: Option<Form>,
    /// 用户不想提交的；新出现的文件默认都提交。
    left_out: HashSet<PathBuf>,
    /// 正在做什么，能不能停。
    busy: Option<(Msg, bool)>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<GitEvent> for GitPanel {}
impl EventEmitter<PanelEvent> for GitPanel {}

impl GitPanel {
    /// 还没有打开文件夹。
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message =
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder(t(Msg::GitMessagePlaceholder)));
        let mut line = |msg| cx.new(|cx| InputState::new(window, cx).placeholder(t(msg)));
        let (name, email, url) = (line(Msg::GitName), line(Msg::GitEmail), line(Msg::GitUrl));
        // 有没有内容决定按钮能不能点
        let changed = |cx: &mut Context<Self>, event: &InputEvent| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        };
        let mut subscriptions = vec![cx.subscribe(&message, move |this, _, event, cx| match event {
            // 和 VS Code 一样，Ctrl+Enter 提交
            InputEvent::PressEnter { secondary: true, .. } if this.can_commit(cx) => cx.emit(GitEvent::Commit),
            _ => changed(cx, event),
        })];
        let lines = [&name, &email, &url];
        subscriptions.extend(lines.map(|input| cx.subscribe(input, move |_, _, event, cx| changed(cx, event))));
        GitPanel {
            focus: cx.focus_handle(),
            state: State::default(),
            message,
            name,
            email,
            url,
            form: None,
            left_out: HashSet::new(),
            busy: None,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// 现在的样子。
    pub fn state(&self) -> &State {
        &self.state
    }

    /// 仓库和它的状态，可以用的时候才有。
    pub fn ready(&self) -> Option<(&Repo, &Status)> {
        match &self.state {
            State::Ready(repo, status) => Some((repo, status)),
            _ => None,
        }
    }

    /// 换成新的样子。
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

    /// 正在做别的，不能再开始。
    pub fn busy(&self) -> bool {
        self.busy.is_some()
    }

    /// 开始做一件事。
    pub fn begin(&mut self, what: Msg, can_stop: bool, cx: &mut Context<Self>) {
        self.busy = Some((what, can_stop));
        self.error = None;
        cx.notify();
    }

    /// 做完了；没有做成时给出原因。
    pub fn end(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.busy = None;
        self.error = error.map(Into::into);
        cx.notify();
    }

    /// 没有做成的原因。
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 要用户填的东西；`None` 是收起来。
    pub fn ask(&mut self, form: Option<Form>, window: &mut Window, cx: &mut Context<Self>) {
        self.form = form;
        let first = match form {
            Some(Form::Identity) => &self.name,
            Some(Form::Remote) => &self.url,
            None => return cx.notify(),
        };
        first.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// 正在要用户填什么。
    pub fn asking(&self) -> Option<Form> {
        self.form
    }

    /// 写好的提交说明。
    pub fn message(&self, cx: &App) -> String {
        self.message.read(cx).value().trim().to_owned()
    }

    /// 换掉提交说明。
    pub fn set_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    }

    /// 要提交的文件。合并时必须一起提交。
    pub fn chosen(&self) -> Vec<File> {
        let Some((_, status)) = self.ready() else { return vec![] };
        status.files.iter().filter(|file| status.merging || !self.left_out.contains(&file.path)).cloned().collect()
    }

    /// 要不要提交这个文件。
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

    /// 把光标放进提交说明。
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

    /// 发出一件事的按钮。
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

    /// 分支、领先和落后几个提交，拉取和推送。
    fn head(&self, status: &Status, cx: &mut Context<Self>) -> impl IntoElement {
        let counts = [("↑", status.ahead), ("↓", status.behind)];
        let counts: String = counts.iter().filter(|(_, n)| *n > 0).map(|(sign, n)| format!(" {sign}{n}")).collect();
        let branch = status.branch.clone().unwrap_or_else(|| t(Msg::GitDetached).to_owned());
        let row =
            h_flex().gap_1().child(div().flex_1().min_w_0().truncate().text_sm().child(format!("{branch}{counts}")));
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

    fn form(&self, form: Form, cx: &mut Context<Self>) -> impl IntoElement {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let muted = cx.theme().muted_foreground;
        let (hint, inputs, values) = match form {
            Form::Identity => {
                (Msg::GitIdentityHint, vec![&self.name, &self.email], vec![value(&self.name), value(&self.email)])
            }
            Form::Remote => (Msg::GitRemoteHint, vec![&self.url], vec![value(&self.url)]),
        };
        let ready = !self.busy() && values.iter().all(|value| !value.is_empty());
        let ok = Button::new("git-form-ok").small().primary().label(t(Msg::GitFormOk)).disabled(!ready).on_click(
            cx.listener(move |_, _, _, cx| {
                cx.emit(match form {
                    Form::Identity => GitEvent::Identity(values[0].clone(), values[1].clone()),
                    Form::Remote => GitEvent::Connect(values[0].clone()),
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
            // 合并时单独放弃一个文件，会悄悄丢掉另一边的修改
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

    /// 正在做什么，或者为什么没有做成。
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

impl BasePanel for GitPanel {
    fn panel_name(&self) -> &'static str {
        "Git"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for GitPanel {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        "Git"
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let say = |text: String, button: Option<Button>, progress: Option<AnyElement>| {
            v_flex()
                .p_3()
                .gap_2()
                .text_sm()
                .child(div().text_color(muted).child(text))
                .children(button.map(|button| h_flex().child(button.primary())))
                .children(progress)
                .into_any_element()
        };
        let content = match self.state.clone() {
            State::NoFolder => say(t(Msg::FilesEmpty).to_owned(), None, None),
            State::NoRepo => {
                let button = self.button("git-init", t(Msg::GitInit), || GitEvent::Init, cx);
                say(t(Msg::GitNoRepo).to_owned(), Some(button), self.progress(cx))
            }
            State::NotAllowed(repo) => {
                let button = self.button("git-allow", t(Msg::GitAllow), || GitEvent::Allow, cx);
                say(fill(t(Msg::GitNotAllowed), &[("path", &repo.root.display())]), Some(button), None)
            }
            State::Failed(why) => say(why, None, None),
            State::Ready(_, status) => self.ready_view(&status, cx),
        };
        v_flex().size_full().track_focus(&self.focus).child(content)
    }
}

/// 对比面板发出的事。
pub enum DiffEvent {
    /// 到正文的这一行（从 0 开始）。
    Open(PathBuf, usize),
    /// 用户关掉了面板。
    Closed,
}

/// 和上次提交相比，一个文件改了什么。只能看。
pub struct DiffView {
    focus: FocusHandle,
    file: File,
    /// 磁盘上的位置。
    path: PathBuf,
    rows: Vec<Row>,
    /// 没有可以显示的内容时说一句话。
    note: Option<SharedString>,
    list: ListState,
}

impl EventEmitter<DiffEvent> for DiffView {}
impl EventEmitter<PanelEvent> for DiffView {}

impl DiffView {
    /// 空的，等 [`DiffView::set`] 给出内容。
    pub fn new(file: File, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        DiffView { focus: cx.focus_handle(), file, path, rows: vec![], note: None, list }
    }

    /// 正在看哪个文件。
    pub fn file(&self) -> &File {
        &self.file
    }

    /// 看到的内容。
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// 换成新的内容；还是同一个文件时留在原处。
    pub fn set(&mut self, file: File, path: PathBuf, result: Result<Option<Vec<Row>>, String>, cx: &mut Context<Self>) {
        let same = self.path == path;
        (self.file, self.path) = (file, path);
        let (rows, note) = match result {
            Ok(Some(rows)) if rows.is_empty() => (rows, Some(t(Msg::GitDiffSame).into())),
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
                // 空行也算改动时，用一小块颜色表示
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

impl BasePanel for DiffView {
    fn panel_name(&self) -> &'static str {
        "Diff"
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DiffEvent::Closed);
    }
}

impl Panel for DiffView {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        fill(t(Msg::GitDiffTitle), &[("name", &display_name(&self.path))])
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = v_flex().size_full().track_focus(&self.focus);
        if let Some(note) = &self.note {
            return base.p_3().text_sm().text_color(cx.theme().muted_foreground).child(note.clone());
        }
        let rows = cx.processor(|this, ix: usize, _, cx| this.row(ix, cx));
        base.py_1()
            .text_size(cx.theme().mono_font_size)
            .font_family(cx.theme().mono_font_family.clone())
            .child(list(self.list.clone(), rows).flex_1().min_h_0())
    }
}
