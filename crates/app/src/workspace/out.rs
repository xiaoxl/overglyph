//! Windows that were pulled out. They belong to the same project as the main window: whichever window a command is
//! pressed in, the main window carries it out.

use overglyph_core::project::{Out, OutPanel, Place};
use overglyph_core::run::Extent;
use overglyph_terminal::program::Kind;

use super::*;
use crate::dock::OutId;

/// What surrounds the tabs in a pulled-out window: the title bar and the commands.
struct Frame {
    out: OutId,
    content: AnyView,
    dock: WeakEntity<Dock>,
    workspace: WeakEntity<Workspace>,
    main: AnyWindowHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// A window that was pulled out last time; its tabs are put back one by one as they appear.
pub(super) struct Waiting {
    saved: Out,
    /// Tabs that have not appeared yet.
    left: Vec<OutPanel>,
    /// The window, once opened.
    out: Option<OutId>,
}

impl Waiting {
    pub(super) fn new(saved: Out) -> Self {
        Waiting { left: saved.panels.clone(), saved, out: None }
    }
}

/// The panels in a pulled-out window.
fn inside_of(dock: &Dock, out: Option<OutId>, cx: &App) -> Vec<PanelId> {
    let groups = dock.groups(cx).into_iter().filter(|group| group.out.is_some() && group.out == out);
    groups.flat_map(|group| group.panels).collect()
}

/// Makes all windows pulled out from now on use our title bar and commands; when the main window closes, they close
/// too.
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
            // The title follows the tab being shown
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

/// Makes the main window do something. The current window is still handling an event, so this waits until it is done.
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
    /// One of our windows came to the front, or left it.
    pub(super) fn window_switched(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        if active {
            self.reload_settings(window, cx);
            self.refresh_files(cx);
            self.check_disk(true, window, cx);
        } else {
            // The user went to another window, so there is no need to wait
            for tab in self.tabs.clone() {
                self.auto_save(&tab, window, cx);
            }
        }
    }

    /// Does something in the window the tab is in.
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

    /// Puts the cursor at the start of a line (counted from 0).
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

    /// The pulled-out windows, restored at the next start. Tabs still being waited for count too, otherwise they would
    /// be forgotten when the project is left halfway through.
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

    /// The files open last time have all been opened: those that did not appear were deleted, so stop waiting for them;
    /// each window shows the tab it showed last time.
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

    /// If a tab that just appeared was in a pulled-out window last time, puts it back there.
    pub(super) fn restore_outs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.outs.iter().all(|one| one.left.is_empty()) {
            return;
        }
        let mut waiting = std::mem::take(&mut self.outs);
        let groups = self.dock.read(cx).groups(cx);
        // The user closed that window, so the rest need not go into it either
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
            // The new window jumps to the front, but the user is typing in the main window
            cx.spawn_in(window, async move |_, cx| {
                let _ = cx.update(|window, _| window.activate_window());
            })
            .detach();
        }
    }

    /// The user wants to see this tab: brings its window to the front.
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

/// Makes all commands available inside this element.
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
        .on(|this, _: &PreviewPicture, window, cx| this.preview_picture(window, cx))
        .on(|this, _: &CheckUpdate, window, cx| this.check_update(window, cx))
        .on(|this, _: &CloneRepository, window, cx| this.ask_clone(window, cx))
        .on(|this, _: &FindInFiles, window, cx| this.find_in_files(window, cx))
        .on(|this, _: &ShowGit, window, cx| this.show_git(window, cx))
        .on(|this, _: &ShowHistory, window, cx| this.show_history(window, cx))
        .on(|this, _: &ShowFiles, _, cx| this.show_files(cx))
        .on(|this, _: &ToggleLive, window, cx| this.toggle_live(window, cx))
        .on(|this, _: &ToggleWeb, window, cx| this.toggle_web(window, cx))
        .on(|this, _: &ToggleMarkdown, window, cx| this.toggle_markdown(window, cx))
        .on(|this, _: &ToggleSync, window, cx| this.toggle_sync(window, cx))
        .on(|this, _: &TogglePdfDark, window, cx| this.toggle_pdf_dark(window, cx))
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
        .on(|this, _: &OpenSettings, window, cx| drop(this.open_settings(options::Page::Look, window, cx)))
        .on(|this, _: &OpenSettingsFile, window, cx| this.open_settings_file(window, cx))
        .on(|this, _: &CheckTools, window, cx| drop(this.check_tools(window, cx)))
        .on(|this, _: &FontLarger, window, cx| this.zoom(Some(1.), window, cx))
        .on(|this, _: &FontSmaller, window, cx| this.zoom(Some(-1.), window, cx))
        .on(|this, _: &FontReset, window, cx| this.zoom(None, window, cx))
        .on(|this, _: &SwitchLanguage, window, cx| this.switch_language(window, cx));
    commands.element
}
