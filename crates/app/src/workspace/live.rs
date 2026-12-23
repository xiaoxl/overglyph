//! Quarto 的实时预览：常驻的程序在后台，结果在网页面板里。只由用户打开，每个窗口最多一个。

use std::ops::RangeInclusive;
use std::rc::Rc;

use overglyph_core::language::Language;
use overglyph_quarto::preview::{self, Preview};
use overglyph_quarto::{Failure, Tool};

use super::*;

/// 正在进行的实时预览。
pub(super) struct Live {
    /// 正在看的文件。
    file: PathBuf,
    /// 所在的 Quarto 项目。
    project: Option<PathBuf>,
    /// 指定的格式。
    to: Option<String>,
    /// 能看了以后才有。
    ready: Option<(Tool, String)>,
    /// 上次对齐到源码的哪一行；`None` 表示接下来的滚动是网页引起的。
    scrolled: Option<Option<usize>>,
    /// 源码里选中的行，已经在网页上标出来了。
    selected: Option<RangeInclusive<usize>>,
    _preview: Rc<Preview>,
    _task: Task<()>,
}

enum Event {
    Ready(Tool, String),
    Ended(Result<String, Failure>),
}

/// 文档要输出哪些格式；它自己没有写就看项目的。
pub(super) fn formats(file: &Path, text: &str) -> Vec<String> {
    let config = preview::project(file).and_then(|(_, config)| std::fs::read_to_string(config).ok());
    preview::declared(text, config.as_deref())
}

impl Workspace {
    /// 打开实时预览；正在看的就是当前文件时关掉。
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
            // 预览看的是磁盘上的文件
            if tab.read_with(cx, |tab, _| tab.dirty())
                && !Self::save_steps(&this, &tab, Saving::Asked, cx).await.unwrap_or(false)
            {
                return;
            }
            if Self::ask_trust(&this, &path, root, true, cx).await.unwrap_or(false) {
                let _ = Self::look_again(&this, cx).await;
                // q2 的预览没有 Jupyter 时什么也不说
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
        // 先结束旧的
        self.stop_live(cx);
        let folder = project.clone().or_else(|| file.parent().map(Path::to_owned)).unwrap_or_default();
        let preview = Rc::new(Preview::default());
        cx.global_mut::<Session>().watch_preview(&preview);
        let runner = preview.runner(file.clone(), folder, to.clone(), self.quarto_vars(&file));
        let (send, events) = async_channel::unbounded();
        // 会一直运行，不占用公用的后台线程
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

    /// 环境换了，正在运行的还用着旧的，重新启动。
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
        // 启动时用户可能已经换了文件
        self.follow_live(window, cx);
        cx.notify();
    }

    fn live_ended(&mut self, ended: Result<String, Failure>, window: &mut Window, cx: &mut Context<Self>) {
        let no_jupyter = matches!(&ended, Ok(said) if overglyph_quarto::needs_jupyter(said));
        if no_jupyter && self.found.environment.missing.is_empty() {
            self.offer_jupyter(window, cx);
        }
        let text = match ended {
            // 实时预览不做 PDF，不会覆盖
            Err(Failure::Cancelled | Failure::Overwrites(_)) => return,
            Err(Failure::NoQuarto) => t(Msg::NoticeNoQuarto).to_owned(),
            Err(Failure::Io(e)) => fill(t(Msg::NoticeLiveEnded), &[("error", &e)]),
            Ok(said) => fill(t(Msg::NoticeLiveEnded), &[("error", &said)]),
        };
        self.notify_user(NotificationType::Error, text, window, cx);
        // 正在它自己的任务里，出去以后再丢掉
        let this = cx.weak_entity();
        cx.defer(move |cx| drop(this.update(cx, |this, cx| this.stop_live(cx))));
    }

    /// 结束实时预览，网页留着。
    pub(super) fn stop_live(&mut self, cx: &mut Context<Self>) {
        if self.live.take().is_some() {
            self.mark_live(cx);
            cx.notify();
        }
    }

    /// 结束实时预览，关掉网页面板。
    pub(super) fn close_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.live.as_ref().is_some_and(|live| live.ready.is_some());
        self.stop_live(cx);
        if shown && self.web.is_some() {
            self.toggle_web(window, cx);
        }
    }

    /// 实时预览的网址，还没准备好时是空的。
    pub fn live(&self) -> Option<&str> {
        self.live.as_ref().map(|live| live.ready.as_ref().map_or("", |(_, url)| url))
    }

    /// 正在网页里看的文件。
    pub(super) fn live_file(&self) -> Option<&Path> {
        self.live.as_ref().filter(|live| live.ready.is_some()).map(|live| &*live.file)
    }

    /// 实时预览会自己更新这个文件，保存后不用再渲染。
    pub(super) fn live_covers(&self, path: &Path) -> bool {
        let Some(live) = &self.live else { return false };
        live.file == path || live.project.as_ref().is_some_and(|project| path.starts_with(project))
    }

    /// 正在实时预览的文件早点保存。Quarto 1 每次更新都会运行代码，不催它。
    pub(super) fn mark_live(&mut self, cx: &mut Context<Self>) {
        let quick = matches!(self.live.as_ref().and_then(|live| live.ready.as_ref()), Some((Tool::Q2, _)));
        for tab in &self.tabs {
            let hurry = quick && tab.read(cx).path.as_deref().is_some_and(|path| self.live_covers(path));
            if tab.read(cx).hurry != hurry {
                tab.update(cx, |tab, _| tab.hurry = hurry);
            }
        }
    }

    /// 换到同一个项目里的另一个文件时，预览也换过去。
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

    /// 正在网页里看的文件，编辑它的标签。
    fn live_tab(&self, cx: &App) -> Option<Entity<Tab>> {
        let live = self.live.as_ref().filter(|live| live.ready.is_some())?;
        self.tabs.iter().find(|tab| tab.read(cx).path.as_ref() == Some(&live.file)).cloned()
    }

    /// 编辑器滚动或选中以后，让网页跟上。经常被调用，没有变化就马上返回。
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

    /// 在网页里标出这一行；没有在看这个文件就返回假。
    pub(super) fn show_in_live(&mut self, tab: &Entity<Tab>, line: usize, cx: &mut Context<Self>) -> bool {
        let shown = self.live_tab(cx).as_ref() == Some(tab);
        if let Some(web) = self.web.as_ref().filter(|_| shown) {
            web.read(cx).mark(Some(line..=line), cx);
        }
        shown
    }

    /// 去掉网页里的标记。
    pub(super) fn forget_live_marks(&mut self, cx: &mut Context<Self>) {
        if let (Some(live), Some(web)) = (&mut self.live, &self.web) {
            live.selected = None;
            web.read(cx).mark(None, cx);
        }
    }

    /// 网页里跳转、滚动或选中了内容，对应到源码。
    pub(super) fn on_live(&mut self, event: &WebEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.live_tab(cx) else { return };
        let sync = cx.global::<Session>().settings().sync;
        // 编辑器因此滚动以后，不要再反过来滚网页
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

    /// 状态栏里的说明，点一下关掉。
    pub(super) fn live_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let live = self.live.as_ref()?;
        let label = if live.ready.is_some() { Msg::StatusLive } else { Msg::StatusLiveStarting };
        let button = Button::new("live-status").ghost().xsmall().label(t(label)).tooltip(t(Msg::StatusLiveStop));
        Some(button.on_click(cx.listener(|this, _, window, cx| this.close_live(window, cx))))
    }
}
