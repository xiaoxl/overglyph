//! 预览区里的面板：网页、Markdown 预览和控制台画的图。

use overglyph_core::language::Language;
use overglyph_terminal::plots::Plot;

use super::*;
use crate::dock::NewPanel;
use crate::plots;

impl Workspace {
    /// 把新面板放进预览区，不抢焦点。
    pub(super) fn place_aside(&mut self, panel: impl Into<NewPanel>, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |dock, cx| dock.add(panel, None, cx));
        if let Some(writing) = self.active.clone() {
            self.show(&writing, window, cx);
        }
    }

    /// 网页面板。
    pub fn web(&self) -> Option<&Entity<WebPanel>> {
        self.web.as_ref()
    }

    fn open_web(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<WebPanel> {
        if let Some(web) = &self.web {
            return web.clone();
        }
        let web = cx.new(|cx| WebPanel::new(window, cx));
        self._subscriptions.push(cx.subscribe_in(&web, window, Self::on_web));
        self.web = Some(web.clone());
        self.place_aside(&web, window, cx);
        web
    }

    /// 打开空的网页面板，或者关掉它。
    pub(super) fn toggle_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.web.take() {
            Some(web) => {
                self.stop_live(cx);
                self.dock.update(cx, |dock, cx| dock.remove(web.entity_id(), cx));
            }
            None => {
                self.open_web(window, cx);
            }
        }
    }

    /// 在网页面板里显示本地的网页。
    pub(super) fn show_page(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        // 网站里的页面要用到项目里其他文件夹的样式和图片
        let inside = self.root(cx).filter(|root| path.starts_with(root));
        let Some(root) = inside.or(path.parent()).map(Path::to_owned) else { return };
        let web = self.open_web(window, cx);
        web.update(cx, |web, cx| web.open_file(path, &root, window, cx));
    }

    /// 在网页面板里显示网址，并换到这个面板；不抢焦点。
    pub(super) fn show_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let web = self.open_web(window, cx);
        web.update(cx, |web, cx| web.open_url(url, window, cx));
        self.dock.update(cx, |dock, cx| dock.select(web.entity_id(), cx));
        if let Some(writing) = self.active.clone() {
            self.show(&writing, window, cx);
        }
    }

    fn on_web(&mut self, web: &Entity<WebPanel>, event: &WebEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            WebEvent::Blocked(url) => {
                let text = fill(t(Msg::NoticeWebBlocked), &[("url", url)]);
                self.notify_user(NotificationType::Info, text, window, cx);
            }
            WebEvent::Closed if self.web.as_ref() == Some(web) => {
                self.web = None;
                self.stop_live(cx);
            }
            WebEvent::Closed => {}
            _ => self.on_live(event, window, cx),
        }
    }

    /// 图的面板。
    pub fn plots(&self) -> Option<&Entity<PlotsView>> {
        self.plots.as_ref()
    }

    /// 显示控制台刚画的图；不抢焦点。
    pub(super) fn show_plots(
        &mut self,
        console: EntityId,
        plots: Vec<Plot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = match &self.plots {
            Some(view) => {
                self.dock.update(cx, |dock, cx| dock.select(view.entity_id(), cx));
                view.clone()
            }
            None => {
                let view = cx.new(PlotsView::new);
                self._subscriptions.push(cx.subscribe_in(&view, window, Self::on_plots));
                self.plots = Some(view.clone());
                self.dock.update(cx, |dock, cx| dock.add(&view, None, cx));
                view
            }
        };
        view.update(cx, |view, cx| view.add(console, plots, cx));
    }

    fn on_plots(&mut self, _: &Entity<PlotsView>, event: &PlotsEvent, window: &mut Window, cx: &mut Context<Self>) {
        let png = match event {
            PlotsEvent::Closed => {
                self.plots = None;
                return;
            }
            PlotsEvent::Save(png) => png.clone(),
        };
        let folder = self.console_folder(cx).or_else(std::env::home_dir).unwrap_or_default();
        let answer = cx.prompt_for_new_path(&folder, Some("plot.png"));
        cx.spawn_in(window, async move |this, cx| {
            let failed = match answer.await {
                Ok(Ok(Some(path))) => {
                    cx.background_spawn(async move { plots::save(path, &png) }).await.err().map(|e| e.to_string())
                }
                Ok(Err(e)) => Some(e.to_string()),
                _ => None,
            };
            if let Some(error) = failed {
                let text = fill(t(Msg::PlotNotSaved), &[("error", &error)]);
                let _ =
                    this.update_in(cx, |this, window, cx| this.notify_user(NotificationType::Error, text, window, cx));
            }
        })
        .detach();
    }

    /// Markdown 预览。
    pub fn markdown(&self) -> Option<&Entity<MarkdownView>> {
        self.markdown.as_ref()
    }

    /// 打开或关闭 Markdown 预览，并记住用户的选择。
    pub(super) fn toggle_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let show = self.markdown.is_none();
        self.remember_markdown(show, window, cx);
        match self.markdown.take() {
            Some(view) => self.dock.update(cx, |dock, cx| dock.remove(view.entity_id(), cx)),
            None => self.update_markdown(window, cx),
        }
    }

    fn remember_markdown(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(&[Key::Preview], |s| s.preview = show, window, cx);
    }

    /// 让预览跟上当前标签：是 Markdown 就显示它，没有打开着的 Markdown 时关掉。
    pub(super) fn update_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previewable = |tab: &Tab| matches!(tab.language, Language::Markdown | Language::Quarto) && !tab.reference;
        if !self.tabs.iter().any(|tab| previewable(tab.read(cx))) {
            if let Some(view) = self.markdown.take() {
                self.dock.update(cx, |dock, cx| dock.remove(view.entity_id(), cx));
            }
            return;
        }
        let Some(tab) = self.active.clone().filter(|tab| previewable(tab.read(cx))) else { return };
        let view = match &self.markdown {
            Some(view) => view.clone(),
            None if cx.global::<Session>().settings().preview => {
                let view = cx.new(MarkdownView::new);
                self._subscriptions.push(cx.subscribe_in(&view, window, Self::on_markdown));
                self.markdown = Some(view.clone());
                self.place_aside(&view, window, cx);
                view
            }
            None => return,
        };
        let id = tab.entity_id();
        let tab = tab.read(cx);
        let (name, path, language, text) = (tab.name(), tab.path.clone(), tab.language, tab.text(cx));
        view.update(cx, |view, cx| view.set(id, name, path.as_deref(), language, text, cx));
    }

    /// 预览的是哪个标签。
    fn markdown_tab(&self, cx: &App) -> Option<Entity<Tab>> {
        let source = self.markdown.as_ref()?.read(cx).source()?;
        self.tabs.iter().find(|tab| tab.entity_id() == source).cloned()
    }

    fn on_markdown(
        &mut self,
        view: &Entity<MarkdownView>,
        event: &MarkdownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sync = cx.global::<Session>().settings().sync;
        let Some(tab) = self.markdown_tab(cx) else {
            if matches!(event, MarkdownEvent::Closed) && self.markdown.as_ref() == Some(view) {
                self.markdown = None;
            }
            return;
        };
        let line = |at: usize, cx: &App| {
            let text = tab.read(cx).text(cx);
            text.offset_to_position(at.min(text.len())).line as usize
        };
        match event {
            MarkdownEvent::Jump(at) => {
                let line = line(*at, cx);
                self.show(&tab, window, cx);
                self.put_cursor(&tab, line, window, cx);
                self.raise(&tab, cx);
            }
            MarkdownEvent::Scrolled(at) if sync => {
                let line = line(*at, cx);
                // 编辑器滚动以后不要再反过来滚预览
                self.scrolled = Some((tab.entity_id(), None));
                self.in_window_of(&tab, window, cx, |window, cx| {
                    tab.update(cx, |tab, cx| tab.scroll_to_line(line, window, cx));
                });
            }
            MarkdownEvent::Selected(range) if sync || range.is_empty() => {
                let lines =
                    if range.is_empty() { vec![] } else { (line(range.start, cx)..=line(range.end - 1, cx)).collect() };
                self.in_window_of(&tab, window, cx, |window, cx| {
                    tab.update(cx, |tab, cx| tab.mark(lines, window, cx));
                });
            }
            MarkdownEvent::Scrolled(_) | MarkdownEvent::Selected(_) => {}
            MarkdownEvent::Open(path) => self.open_paths(vec![path.clone()], window, cx),
            // 是用户关的，以后不再自动打开
            MarkdownEvent::Closed if self.markdown.as_ref() == Some(view) => {
                self.markdown = None;
                self.remember_markdown(false, window, cx);
            }
            MarkdownEvent::Closed => {}
        }
    }

    /// 编辑器滚动或选中以后，让预览跟上。经常被调用，没有变化就马上返回。
    pub(super) fn sync_markdown(&mut self, tab: &Entity<Tab>, cx: &mut Context<Self>) {
        let Some(view) = self.markdown.clone().filter(|view| view.read(cx).source() == Some(tab.entity_id())) else {
            return;
        };
        if !cx.global::<Session>().settings().sync {
            return;
        }
        let id = tab.entity_id();
        let editor = tab.read(cx).editor.read(cx);
        let top = editor.visible_row_range().map(|rows| rows.start);
        let selected = Some((id, editor.selected_range()));
        if top.is_some() && self.scrolled != Some((id, top)) {
            // None 是预览自己滚动引起的
            let own = self.scrolled == Some((id, None));
            self.scrolled = Some((id, top));
            let at = editor.text().position_to_offset(&Position::new(top.unwrap_or(0) as u32, 0));
            if !own && !tab.read(cx).scrolling() {
                view.update(cx, |view, cx| view.scroll_to(at, cx));
            }
        }
        if self.selected_source != selected {
            let range = selected.as_ref().map_or(0..0, |(_, range)| range.clone());
            self.selected_source = selected;
            view.update(cx, |view, cx| view.mark(range, cx));
        }
    }
}
