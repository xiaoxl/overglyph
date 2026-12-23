//! 换到另一个文件时，预览区跟着显示它的预览。

use overglyph_tex::target;

use super::*;

impl Workspace {
    /// 各个窗口里正显示着的预览。
    fn shown_previews(&self, cx: &App) -> Vec<PanelId> {
        let groups = self.dock.read(cx).groups(cx);
        groups.into_iter().filter(|group| group.zone == Zone::Preview).filter_map(|group| group.shown).collect()
    }

    /// 这个文件的预览，最终的效果在前。
    fn previews_of(&self, tab: &Entity<Tab>, cx: &App) -> Vec<PanelId> {
        let Some(path) = tab.read(cx).path.clone() else {
            let markdown = self.markdown.iter().filter(|view| view.read(cx).source() == Some(tab.entity_id()));
            return markdown.map(|view| view.entity_id()).collect();
        };
        let made = self.rendered_pdfs.get(&path);
        let pdfs = self.pdfs.iter().filter(|pdf| {
            let pdf = pdf.read(cx);
            made.is_some_and(|made| pdf.path() == made) || pdf.sync().is_some_and(|sync| sync.contains(&path))
        });
        let web = self.web.iter().filter(|web| {
            let file = web.read(cx).file();
            let page = file.is_some_and(|file| file == path || self.rendered.as_ref() == Some(&path));
            page || self.live_file() == Some(&*path)
        });
        let markdown = self.markdown.iter().filter(|view| view.read(cx).source() == Some(tab.entity_id()));
        let pdfs = pdfs.map(|pdf| pdf.entity_id());
        let web = web.map(|web| web.entity_id());
        pdfs.chain(web).chain(markdown.map(|view| view.entity_id())).collect()
    }

    /// 让预览显示正在写的文件，预览在哪个窗口就在哪里显示。同一个文件有几种预览时，用上次看的那一种。
    pub(super) fn follow_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone().filter(|tab| !tab.read(cx).reference) else { return };
        let shown = self.shown_previews(cx);
        let candidates = self.previews_of(&tab, cx);
        let last = self.watched.get(&tab.entity_id()).copied().filter(|id| candidates.contains(id));
        let seen = |id: &PanelId| shown.contains(id);
        if !last.as_ref().map_or_else(|| candidates.iter().any(seen), seen) {
            if let Some(id) = last.or(candidates.first().copied()) {
                self.dock.update(cx, |dock, cx| dock.select(id, cx));
            } else if self.dock.read(cx).group_in(Zone::Preview, cx).is_none() {
                // 主窗口的预览区没有打开，不替用户打开
            } else if let Some(path) = tab.read(cx).path.clone().filter(|path| is_tex_source(path)) {
                self.show_built_pdf(path, window, cx);
            }
        }
    }

    /// 记住这个文件在看哪一种预览。
    pub(super) fn remember_preview(&mut self, cx: &App) {
        let shown = self.shown_previews(cx);
        // 快速预览只有一个，换文件时它跟着变，不是用户选了它
        let before = std::mem::replace(&mut self.previewed, shown);
        let new = self.previewed.iter().find(|id| !before.contains(id)).copied();
        if let (Some(tab), Some(new)) = (&self.active, new)
            && self.previews_of(tab, cx).contains(&new)
        {
            self.watched.insert(tab.entity_id(), new);
        }
    }

    /// 以前编译好的 PDF，不用重新编译就能看。
    fn show_built_pdf(&mut self, source: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (entry, root, last) = (self.entry.clone(), self.root(cx).map(Path::to_owned), self.main.clone());
        let find = cx.background_spawn({
            let source = source.clone();
            async move {
                let main = target::main_file(entry.as_deref(), Some(&source), root.as_deref(), last.as_deref())?;
                let pdf = main.parent()?.join(overglyph_tex::build::OUT).join(main.file_name()?).with_extension("pdf");
                let sync = SyncTex::open(&pdf).ok()??;
                // 主文件是猜的，要真的用到了这个文件才算
                sync.contains(&source).then_some((pdf, sync))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some((pdf, sync)) = find.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let still = this.active.as_ref().is_some_and(|tab| tab.read(cx).path.as_ref() == Some(&source));
                if still && !this.pdfs.iter().any(|view| view.read(cx).path() == pdf) {
                    this.show_pdf(pdf, false, Some(sync), window, cx);
                }
            });
        })
        .detach();
    }
}
