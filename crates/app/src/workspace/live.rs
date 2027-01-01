//! Quarto's live preview: a long-running program in the background, with the result in the web panel. Only the user
//! opens it, and each window has at most one.

use std::ops::RangeInclusive;
use std::rc::Rc;

use overglyph_core::language::Language;
use overglyph_quarto::preview::{self, Preview};
use overglyph_quarto::{Failure, Tool};

use super::*;

/// The live preview in progress.
pub(super) struct Live {
    /// The file being viewed.
    file: PathBuf,
    /// The Quarto project it belongs to.
    project: Option<PathBuf>,
    /// The requested format.
    to: Option<String>,
    /// Only set once it can be viewed.
    ready: Option<(Tool, String)>,
    /// The source line it was last aligned to; `None` means the next scroll is caused by the page.
    scrolled: Option<Option<usize>>,
    /// The lines selected in the source, already marked in the page.
    selected: Option<RangeInclusive<usize>>,
    _preview: Rc<Preview>,
    _task: Task<()>,
}

enum Event {
    Ready(Tool, String),
    Ended(Result<String, Failure>),
}

/// The formats the document is rendered to; if it does not say so itself, the project's are used.
pub(super) fn formats(file: &Path, text: &str) -> Vec<String> {
    let config = preview::project(file).and_then(|(_, config)| std::fs::read_to_string(config).ok());
    preview::declared(text, config.as_deref())
}

impl Workspace {
    /// Opens the live preview; closes it when the current file is the one being viewed.
    pub(super) fn toggle_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active.clone().filter(|tab| {
            let tab = tab.read(cx);
            let markdown = tab.language == Language::Markdown && self.kind() == Kind::Quarto;
            (tab.language == Language::Quarto || markdown) && !tab.reference
        });
        let path = tab.as_ref().and_then(|tab| tab.read(cx).path.clone());
        if let Some(live) = &self.live
            && path.as_ref().is_none_or(|path| live.file == *path)
        {
            return self.close_live(window, cx);
        }
        let Some((tab, path)) = tab.zip(path) else {
            return self.notify_user(NotificationType::Info, t(Msg::NoticeLiveOnlyQuarto).to_owned(), window, cx);
        };
        let root = self.root(cx).map(Path::to_owned);
        cx.spawn_in(window, async move |this, cx| {
            // The preview shows the file on disk
            if tab.read_with(cx, |tab, _| tab.dirty())
                && !Self::save_steps(&this, &tab, Saving::Asked, cx).await.unwrap_or(false)
            {
                return;
            }
            if Self::ask_trust(&this, &path, root, true, cx).await.unwrap_or(false) {
                let _ = Self::look_again(&this, cx).await;
                // q2's preview says nothing when Jupyter is missing
                let python = tab.read_with(cx, |tab, cx| {
                    tab.text(cx).to_string().lines().any(|line| line.trim_start().starts_with("```{python"))
                });
                let environment = this.read_with(cx, |this, _| this.environment().clone()).unwrap_or_default();
                let lacks = cx.background_spawn(async move { python && environment.lacks_jupyter() }).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.explain_missing(window, cx);
                    if lacks {
                        this.offer_jupyter(window, cx);
                    }
                    this.start_live(&tab, path, window, cx);
                });
            }
        })
        .detach();
    }

    fn start_live(&mut self, tab: &Entity<Tab>, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let to = preview::web_format(&formats(&file, &tab.read(cx).text(cx).to_string()));
        let project = preview::project(&file).map(|(folder, _)| folder);
        // Stop the old one first
        self.stop_live(cx);
        let folder = project.clone().or_else(|| file.parent().map(Path::to_owned)).unwrap_or_default();
        let preview = Rc::new(Preview::default());
        cx.global_mut::<Session>().watch_preview(&preview);
        let runner = preview.runner(file.clone(), folder, to.clone(), self.quarto_vars(&file));
        let (send, events) = async_channel::unbounded();
        // Keeps running, so it doesn't take up a shared background thread
        std::thread::spawn(move || {
            let ended = runner.run(|tool, url| drop(send.try_send(Event::Ready(tool, url))));
            let _ = send.try_send(Event::Ended(ended));
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = this.update_in(cx, |this, window, cx| match event {
                    Event::Ready(tool, url) => this.live_ready(tool, url, window, cx),
                    Event::Ended(ended) => this.live_ended(ended, window, cx),
                });
                if done.is_err() {
                    break;
                }
            }
        });
        self.live = Some(Live {
            file,
            project,
            to,
            ready: None,
            scrolled: None,
            selected: None,
            _preview: preview,
            _task: task,
        });
        cx.notify();
    }

    /// The environment changed and the running preview still uses the old one; restarts it.
    pub(super) fn restart_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.live.as_ref().map(|live| live.file.clone()) else { return };
        let tab = self.tabs.iter().find(|tab| tab.read(cx).path.as_ref() == Some(&file)).cloned();
        if let Some(tab) = tab {
            self.start_live(&tab, file, window, cx);
        }
    }

    fn live_ready(&mut self, tool: Tool, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &mut self.live else { return };
        live.ready = Some((tool, url.clone()));
        self.show_url(&url, window, cx);
        self.mark_live(cx);
        // The user may have switched files while it was starting
        self.follow_live(window, cx);
        cx.notify();
    }

    fn live_ended(&mut self, ended: Result<String, Failure>, window: &mut Window, cx: &mut Context<Self>) {
        let no_jupyter = matches!(&ended, Ok(said) if overglyph_quarto::needs_jupyter(said));
        if no_jupyter && self.found.environment.missing.is_empty() {
            self.offer_jupyter(window, cx);
        }
        let text = match ended {
            // The live preview does not make PDFs, so it never overwrites one
            Err(Failure::Cancelled | Failure::Overwrites(_)) => return,
            Err(Failure::NoQuarto) => t(Msg::NoticeNoQuarto).to_owned(),
            Err(Failure::Io(e)) => fill(t(Msg::NoticeLiveEnded), &[("error", &e)]),
            Ok(said) => fill(t(Msg::NoticeLiveEnded), &[("error", &said)]),
        };
        self.notify_user(NotificationType::Error, text, window, cx);
        // This runs inside its own task; drop it after leaving
        let this = cx.weak_entity();
        cx.defer(move |cx| drop(this.update(cx, |this, cx| this.stop_live(cx))));
    }

    /// Stops the live preview and keeps the page.
    pub(super) fn stop_live(&mut self, cx: &mut Context<Self>) {
        if self.live.take().is_some() {
            self.mark_live(cx);
            cx.notify();
        }
    }

    /// Stops the live preview and closes the web panel.
    pub(super) fn close_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.live.as_ref().is_some_and(|live| live.ready.is_some());
        self.stop_live(cx);
        if shown && self.web.is_some() {
            self.toggle_web(window, cx);
        }
    }

    /// The URL of the live preview; empty when it is not ready yet.
    pub fn live(&self) -> Option<&str> {
        self.live.as_ref().map(|live| live.ready.as_ref().map_or("", |(_, url)| url))
    }

    /// The file being viewed in the page.
    pub(super) fn live_file(&self) -> Option<&Path> {
        self.live.as_ref().filter(|live| live.ready.is_some()).map(|live| &*live.file)
    }

    /// The live preview updates this file by itself, so there is no need to render after saving.
    pub(super) fn live_covers(&self, path: &Path) -> bool {
        let Some(live) = &self.live else { return false };
        live.file == path || live.project.as_ref().is_some_and(|project| path.starts_with(project))
    }

    /// Saves the file in the live preview sooner. Quarto 1 runs the code on every update, so it is not rushed.
    pub(super) fn mark_live(&mut self, cx: &mut Context<Self>) {
        let quick = matches!(self.live.as_ref().and_then(|live| live.ready.as_ref()), Some((Tool::Q2, _)));
        for tab in &self.tabs {
            let hurry = quick && tab.read(cx).path.as_deref().is_some_and(|path| self.live_covers(path));
            if tab.read(cx).hurry != hurry {
                tab.update(cx, |tab, _| tab.hurry = hurry);
            }
        }
    }

    /// When switching to another file in the same project, the preview switches too.
    pub(super) fn follow_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        let (Some(project), Some((Tool::Q2, url))) = (&live.project, &live.ready) else { return };
        let Some(tab) = self.active.as_ref().map(|tab| tab.read(cx)) else { return };
        let Some(path) = tab.path.clone().filter(|path| *path != live.file && has_extension(path, &["qmd"])) else {
            return;
        };
        let Ok(inside) = path.strip_prefix(project) else { return };
        if preview::web_format(&formats(&path, &tab.text(cx).to_string())) != live.to {
            return;
        }
        let url = preview::page(url, inside);
        if let Some(live) = &mut self.live {
            live.file = path;
            (live.scrolled, live.selected) = (None, None);
        }
        self.show_url(&url, window, cx);
        self.mark_live(cx);
    }

    /// The tab editing the file being viewed in the page.
    fn live_tab(&self, cx: &App) -> Option<Entity<Tab>> {
        let live = self.live.as_ref().filter(|live| live.ready.is_some())?;
        self.tabs.iter().find(|tab| tab.read(cx).path.as_ref() == Some(&live.file)).cloned()
    }

    /// Makes the page follow after the editor scrolls or the selection changes. Called often; returns immediately when
    /// nothing changed.
    pub(super) fn sync_live(&mut self, tab: &Entity<Tab>, cx: &mut Context<Self>) {
        if self.live.is_none() || !cx.global::<Session>().settings().sync || self.live_tab(cx).as_ref() != Some(tab) {
            return;
        }
        let (Some(live), Some(web)) = (&mut self.live, &self.web) else { return };
        let tab = tab.read(cx);
        let top = tab.editor.read(cx).visible_row_range().map(|rows| rows.start + 1);
        if top.is_some() && live.scrolled != Some(top) {
            let own = live.scrolled.replace(top) == Some(None);
            if let Some(top) = top.filter(|_| !own && !tab.scrolling()) {
                web.read(cx).align(top, cx);
            }
        }
        let selected = tab.selected_lines(cx);
        if live.selected != selected {
            live.selected = selected.clone();
            web.read(cx).mark(selected, cx);
        }
    }

    /// Marks this line in the page; returns false if this file is not the one being viewed.
    pub(super) fn show_in_live(&mut self, tab: &Entity<Tab>, line: usize, cx: &mut Context<Self>) -> bool {
        let shown = self.live_tab(cx).as_ref() == Some(tab);
        if let Some(web) = self.web.as_ref().filter(|_| shown) {
            web.read(cx).mark(Some(line..=line), cx);
        }
        shown
    }

    /// Removes the marks in the page.
    pub(super) fn forget_live_marks(&mut self, cx: &mut Context<Self>) {
        if let (Some(live), Some(web)) = (&mut self.live, &self.web) {
            live.selected = None;
            web.read(cx).mark(None, cx);
        }
    }

    /// Something was navigated to, scrolled or selected in the page; maps it to the source.
    pub(super) fn on_live(&mut self, event: &WebEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.live_tab(cx) else { return };
        let sync = cx.global::<Session>().settings().sync;
        // After the editor scrolls because of this, don't scroll the page back in turn
        let follow = |this: &mut Self| {
            if let Some(live) = &mut this.live {
                live.scrolled = Some(None);
            }
        };
        match event {
            WebEvent::Jump(line) => {
                let Some(path) = tab.read(cx).path.clone() else { return };
                follow(self);
                if let Some(web) = &self.web {
                    web.read(cx).release_keys(cx);
                }
                self.go_to(path, Some(line - 1), window, cx);
            }
            WebEvent::Scrolled(line) if sync => {
                follow(self);
                self.in_window_of(&tab, window, cx, |window, cx| {
                    tab.update(cx, |tab, cx| tab.scroll_to_line(line - 1, window, cx));
                });
            }
            WebEvent::Selected(Some(lines)) if sync => {
                follow(self);
                let lines = (lines.start() - 1..*lines.end()).collect();
                self.in_window_of(&tab, window, cx, |window, cx| {
                    tab.update(cx, |tab, cx| tab.mark(lines, window, cx));
                });
            }
            WebEvent::Selected(None) => tab.update(cx, |tab, cx| tab.mark(vec![], window, cx)),
            _ => {}
        }
    }

    /// The note in the status bar; click to close the preview.
    pub(super) fn live_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let live = self.live.as_ref()?;
        let label = if live.ready.is_some() { Msg::StatusLive } else { Msg::StatusLiveStarting };
        let button = Button::new("live-status").ghost().xsmall().label(t(label)).tooltip(t(Msg::StatusLiveStop));
        Some(button.on_click(cx.listener(|this, _, window, cx| this.close_live(window, cx))))
    }
}
