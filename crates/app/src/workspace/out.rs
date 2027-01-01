//! 拆出来的窗口。它们和主窗口是同一个项目：在哪个窗口按下命令，都由主窗口来做。

use overglyph_core::project::{Out, OutPanel, Place};
use overglyph_terminal::program::Kind;

use super::*;
use crate::dock::OutId;
use crate::run::Extent;

/// 拆出来的窗口里，标签外面的那一圈：标题栏和命令。
struct Frame {
    out: OutId,
    content: AnyView,
    dock: WeakEntity<Dock>,
    workspace: WeakEntity<Workspace>,
    main: AnyWindowHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// 上次拆出来的一个窗口，里面的标签出现一个就放回去一个。
pub(super) struct Waiting {
    saved: Out,
    /// 还没有出现的标签。
    left: Vec<OutPanel>,
    /// 已经开好的窗口。
    out: Option<OutId>,
}

impl Waiting {
    pub(super) fn new(saved: Out) -> Self {
        Waiting { left: saved.panels.clone(), saved, out: None }
    }
}

/// 一个拆出来的窗口里的面板。
fn inside_of(dock: &Dock, out: Option<OutId>, cx: &App) -> Vec<PanelId> {
    let groups = dock.groups(cx).into_iter().filter(|group| group.out.is_some() && group.out == out);
    groups.flat_map(|group| group.panels).collect()
}

/// 以后拆出来的窗口都用我们的标题栏和命令；主窗口关了，它们也关掉。
pub(super) fn frame_windows(dock: &Entity<Dock>, window: &Window, cx: &mut Context<Workspace>) {
    let (main, workspace) = (window.window_handle(), cx.weak_entity());
    cx.on_release(|this, cx| this.dock.update(cx, |dock, cx| dock.close_outs(cx))).detach();
    let weak = dock.downgrade();
    let frame = move |out, content, window: &mut Window, cx: &mut App| {
        let (dock, workspace) = (weak.clone(), workspace.clone());
        cx.new(|cx| Frame::new(out, content, dock, workspace, main, window, cx)).into()
    };
    dock.update(cx, |dock, cx| dock.set_frame(frame, cx));
}

impl Frame {
    fn new(
        out: OutId,
        content: AnyView,
        dock: WeakEntity<Dock>,
        workspace: WeakEntity<Workspace>,
        main: AnyWindowHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = vec![cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            this.in_main(cx, move |workspace, window, cx| workspace.window_switched(active, window, cx));
        })];
        if let Some(dock) = dock.upgrade() {
            // 标题跟着正显示的标签变
            subscriptions.push(cx.observe(&dock, |_, _, cx| cx.notify()));
        }
        cx.defer_in(window, |this, window, cx| {
            let Some(dock) = this.dock.upgrade() else { return };
            let shown = dock.read(cx).shown_in(this.out, cx);
            match shown {
                Some((id, _)) => dock.update(cx, |dock, cx| dock.focus(id, window, cx)),
                None => this.focus.focus(window, cx),
            }
        });
        Frame { out, content, dock, workspace, main, focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    fn in_main(&self, cx: &mut App, run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) {
        in_main(self.workspace.clone(), self.main, cx, run);
    }
}

/// 让主窗口做一件事。现在的窗口还在处理事情，所以等它做完。
fn in_main(
    workspace: WeakEntity<Workspace>,
    main: AnyWindowHandle,
    cx: &mut App,
    run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    cx.defer(move |cx| {
        let _ = main.update(cx, |_, window, cx| workspace.update(cx, |this, cx| run(this, window, cx)));
    });
}

impl Render for Frame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.dock.upgrade().and_then(|dock| dock.read(cx).shown_in(self.out, cx));
        let title = name.map_or_else(|| "Overglyph".to_owned(), |(_, name)| format!("{name} — Overglyph"));
        window.set_window_title(&title);
        let (dock, out) = (self.dock.clone(), self.out);
        let title_bar = TitleBar::new()
            .on_close_window(move |_, window, cx| {
                if dock.update(cx, |dock, cx| dock.ask_close_out(out, window, cx)).unwrap_or(true) {
                    window.remove_window();
                }
            })
            .child(div().pl_2().text_sm().text_color(cx.theme().muted_foreground).child(title));
        commands(v_flex().size_full(), self.workspace.clone(), self.main)
            .track_focus(&self.focus)
            .child(title_bar)
            .child(div().flex_1().min_h_0().child(self.content.clone()))
    }
}

impl Workspace {
    /// 我们的一个窗口到了最前面，或者离开了。
    pub(super) fn window_switched(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        if active {
            self.reload_settings(window, cx);
            self.refresh_files(cx);
            self.check_disk(true, window, cx);
        } else {
            // 去看别的窗口了，不用等
            for tab in self.tabs.clone() {
                self.auto_save(&tab, window, cx);
            }
        }
    }

    /// 在标签所在的窗口里做一件事。
    pub(super) fn in_window_of(
        &self,
        tab: &Entity<Tab>,
        window: &mut Window,
        cx: &mut App,
        run: impl FnOnce(&mut Window, &mut App),
    ) {
        match self.dock.read(cx).window_of(tab.entity_id(), cx) {
            Some(place) if place.window_id() != window.window_handle().window_id() => {
                let _ = place.update(cx, |_, window, cx| run(window, cx));
            }
            _ => run(window, cx),
        }
    }

    /// 光标放到一行（从 0 开始）的开头。
    pub(super) fn put_cursor(&self, tab: &Entity<Tab>, line: usize, window: &mut Window, cx: &mut App) {
        let editor = tab.read(cx).editor.clone();
        self.in_window_of(tab, window, cx, |window, cx| {
            editor.update(cx, |e, cx| e.set_cursor_position(Position::new(line as u32, 0), window, cx));
        });
    }

    fn out_panel(&self, id: PanelId, cx: &App) -> Option<OutPanel> {
        if let Some(tab) = self.tabs.iter().find(|tab| tab.entity_id() == id) {
            return tab.read(cx).path.clone().map(OutPanel::File);
        }
        if let Some(pdf) = self.pdfs.iter().find(|pdf| pdf.entity_id() == id) {
            return Some(OutPanel::Pdf(pdf.read(cx).path().to_owned()));
        }
        if self.markdown.as_ref().is_some_and(|view| view.entity_id() == id) {
            return Some(OutPanel::Markdown);
        }
        self.web.as_ref().is_some_and(|web| web.entity_id() == id).then_some(OutPanel::Web)
    }

    /// 拆出来的窗口，下次启动时恢复。还没有等到的标签也算，不然只看了一半就会忘掉。
    pub(super) fn out_windows(&self, cx: &App) -> Vec<Out> {
        let dock = self.dock.read(cx);
        let mut found: Vec<(OutId, Out)> = vec![];
        for group in dock.groups(cx) {
            let Some(id) = group.out else { continue };
            if found.last().is_none_or(|(last, _)| *last != id) {
                found.push((id, Out { place: dock.out_place(id, cx), panels: vec![], shown: None }));
            }
            let Some((_, out)) = found.last_mut() else { continue };
            out.panels.extend(group.panels.iter().filter_map(|id| self.out_panel(*id, cx)));
            out.shown = out.shown.take().or(group.shown.and_then(|id| self.out_panel(id, cx)));
        }
        let mut later = vec![];
        for waiting in &self.outs {
            match waiting.out {
                None => later.push(Out { panels: waiting.left.clone(), ..waiting.saved.clone() }),
                Some(id) => {
                    if let Some((_, out)) = found.iter_mut().find(|(out, _)| *out == id) {
                        out.panels.extend(waiting.left.iter().cloned());
                        let same = |old: &Place| out.place.is_none_or(|now| now.near(*old));
                        out.place = waiting.saved.place.filter(same).or(out.place);
                    }
                }
            }
        }
        found.into_iter().map(|(_, out)| out).chain(later).filter(|out| !out.panels.is_empty()).collect()
    }

    /// 上次打开着的文件都打开了：没有出现的是删掉了，不用再等；各个窗口显示上次显示的那个。
    pub(super) fn files_restored(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let writing = self.active.clone();
        for one in &self.outs {
            let inside = inside_of(self.dock.read(cx), one.out, cx);
            let shown = |id: &PanelId| self.out_panel(*id, cx).is_some_and(|panel| one.saved.shown == Some(panel));
            if let Some(id) = inside.into_iter().find(shown) {
                self.dock.update(cx, |dock, cx| dock.select(id, cx));
            }
        }
        if let Some(tab) =
            writing.filter(|tab| self.dock.read(cx).group_of(tab.entity_id(), cx).is_some_and(|g| g.out.is_none()))
        {
            self.show(&tab, window, cx);
        }
        for waiting in &mut self.outs {
            waiting.left.retain(|panel| !matches!(panel, OutPanel::File(_)));
        }
        self.outs.retain(|waiting| !waiting.left.is_empty());
    }

    /// 刚出现的标签上次在拆出来的窗口里，就放回那里。
    pub(super) fn restore_outs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.outs.iter().all(|one| one.left.is_empty()) {
            return;
        }
        let mut waiting = std::mem::take(&mut self.outs);
        let groups = self.dock.read(cx).groups(cx);
        // 用户把那个窗口关了，剩下的也不用放进去了
        waiting.retain(|one| one.out.is_none_or(|out| groups.iter().any(|group| group.out == Some(out))));
        let mut moved = false;
        for id in groups.iter().filter(|group| group.out.is_none()).flat_map(|group| &group.panels).copied() {
            let Some(panel) = self.out_panel(id, cx) else { continue };
            let Some(one) = waiting.iter_mut().find(|one| one.left.contains(&panel)) else { continue };
            one.left.retain(|left| *left != panel);
            let last = inside_of(self.dock.read(cx), one.out, cx).last().copied();
            let place = one.saved.place;
            let opened = self.dock.update(cx, |dock, cx| match last {
                Some(last) => {
                    dock.move_after(id, last, cx);
                    None
                }
                None => dock.take_out_to(id, place, window, cx),
            });
            one.out = one.out.or(opened);
            moved = true;
        }
        self.outs = waiting;
        if moved {
            // 新窗口会跑到最前面，用户在主窗口里写字
            cx.spawn_in(window, async move |_, cx| {
                let _ = cx.update(|window, _| window.activate_window());
            })
            .detach();
        }
    }

    /// 用户要看这个标签：把它的窗口放到最前面。
    pub(super) fn raise(&self, tab: &Entity<Tab>, cx: &mut App) {
        let Some(place) = self.dock.read(cx).window_of(tab.entity_id(), cx) else { return };
        cx.defer(move |cx| {
            let _ = place.update(cx, |_, window, _| {
                if !window.is_window_active() {
                    window.activate_window();
                }
            });
        });
    }
}

struct Commands {
    element: Div,
    workspace: WeakEntity<Workspace>,
    main: AnyWindowHandle,
}

impl Commands {
    fn on<A: Action + Clone>(self, run: fn(&mut Workspace, &A, &mut Window, &mut Context<Workspace>)) -> Self {
        let (workspace, main) = (self.workspace.clone(), self.main);
        let element = self.element.on_action(move |action: &A, window, cx| {
            if window.window_handle().window_id() == main.window_id() {
                let _ = workspace.update(cx, |this, cx| run(this, action, window, cx));
            } else {
                let action = action.clone();
                in_main(workspace.clone(), main, cx, move |this, window, cx| run(this, &action, window, cx));
            }
        });
        Commands { element, ..self }
    }
}

/// 让这里面能用所有的命令。
pub(super) fn commands(element: Div, workspace: WeakEntity<Workspace>, main: AnyWindowHandle) -> Div {
    let commands = Commands { element, workspace, main }
        .on(|this, _: &NewFile, window, cx| this.new_file(window, cx))
        .on(|this, _: &OpenFile, window, cx| this.ask_open(Ask::Files, window, cx))
        .on(|this, _: &OpenFolder, window, cx| this.ask_open(Ask::Project, window, cx))
        .on(|this, _: &AddReference, window, cx| this.ask_open(Ask::Reference, window, cx))
        .on(|this, OpenRecent(path): &OpenRecent, window, cx| {
            this.open_paths(vec![path.clone()], window, cx);
        })
        .on(|this, _: &Save, window, cx| this.save_active(false, window, cx))
        .on(|this, _: &SaveAs, window, cx| this.save_active(true, window, cx))
        .on(|this, _: &CloseTab, window, cx| {
            if let Some(tab) = this.active.clone() {
                this.close(vec![tab], window, cx).detach();
            }
        })
        .on(|this, _: &NextTab, window, cx| this.step_tab(true, window, cx))
        .on(|this, _: &PreviousTab, window, cx| this.step_tab(false, window, cx))
        .on(|this, _: &SplitRight, window, cx| this.split(Beside::Right, window, cx))
        .on(|this, _: &SplitDown, window, cx| this.split(Beside::Below, window, cx))
        .on(|this, _: &Build, window, cx| this.build(true, window, cx))
        .on(|this, _: &BuildPdf, window, cx| this.build_as(true, true, window, cx))
        .on(|this, _: &CancelBuild, _, cx| this.cancel_build(cx))
        .on(|this, _: &BuildWhileTyping, window, cx| this.build_when(true, true, window, cx))
        .on(|this, _: &BuildOnSave, window, cx| this.build_when(true, false, window, cx))
        .on(|this, _: &CopyBuildReport, window, cx| this.copy_build_report(window, cx))
        .on(|this, _: &BuildByHand, window, cx| this.build_when(false, false, window, cx))
        .on(|this, _: &ToggleAutoClose, window, cx| this.toggle_auto_close(window, cx))
        .on(|this, _: &ToggleAutoSave, window, cx| this.toggle_auto_save(window, cx))
        .on(|this, _: &ShowInPdf, window, cx| this.show_in_pdf(window, cx))
        .on(|this, _: &FindInFiles, window, cx| this.find_in_files(window, cx))
        .on(|this, _: &ShowGit, window, cx| this.show_git(window, cx))
        .on(|this, _: &ShowFiles, _, cx| this.show_files(cx))
        .on(|this, _: &ToggleLive, window, cx| this.toggle_live(window, cx))
        .on(|this, _: &ToggleWeb, window, cx| this.toggle_web(window, cx))
        .on(|this, _: &ToggleMarkdown, window, cx| this.toggle_markdown(window, cx))
        .on(|this, _: &ToggleSync, window, cx| this.toggle_sync(window, cx))
        .on(|this, _: &ToggleProblems, _, cx| this.toggle_problems(cx))
        .on(|this, _: &ShowTerminal, window, cx| this.show_terminal(window, cx))
        .on(|this, _: &NewR, window, cx| this.new_console(Kind::R, window, cx))
        .on(|this, _: &NewPython, window, cx| this.new_console(Kind::Python, window, cx))
        .on(|this, _: &NewShell, window, cx| this.new_console(Kind::Shell, window, cx))
        .on(|this, _: &RunCode, window, cx| this.run_code(Extent::Selection, window, cx))
        .on(|this, _: &RunAll, window, cx| this.run_code(Extent::All, window, cx))
        .on(|this, _: &ToggleSidebar, _, cx| {
            this.dock.update(cx, |dock, cx| dock.set_open(Edge::Left, !dock.is_open(Edge::Left, cx), cx));
        })
        .on(|this, _: &ToggleComment, window, cx| this.toggle_comment(window, cx))
        .on(|this, _: &ToggleWrap, window, cx| this.toggle_wrap(window, cx))
        .on(|this, _: &ToggleDark, window, cx| this.toggle_dark(window, cx))
        .on(|this, _: &ShowCommands, window, cx| drop(this.show_commands(window, cx)))
        .on(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx))
        .on(|this, _: &CheckTools, window, cx| drop(this.check_tools(window, cx)))
        .on(|this, _: &FontLarger, window, cx| this.zoom(Some(1.), window, cx))
        .on(|this, _: &FontSmaller, window, cx| this.zoom(Some(-1.), window, cx))
        .on(|this, _: &FontReset, window, cx| this.zoom(None, window, cx))
        .on(|this, _: &SwitchLanguage, window, cx| this.switch_language(window, cx));
    commands.element
}
