//! 打开或换到一个文件时，预览区显示它的预览；以前渲染好的直接拿来看。

use overglyph_quarto::preview;
use overglyph_tex::target;

use super::*;

/// 找到的渲染结果。
enum Made {
    Pdf(PathBuf, Option<SyncTex>),
    Page(PathBuf),
}

/// `source` 以前编译好的 PDF。`main` 是猜的，要真的用到了 `source` 才算。
fn latex_pdf(main: &Path, source: &Path) -> Option<Made> {
    let name = Path::new(main.file_name()?).with_extension("pdf");
    let folder = main.parent()?;
    [folder.join(overglyph_tex::quicktex::OUT).join(&name), folder.join(&name)].into_iter().find_map(|pdf| {
        let sync = pdf.is_file().then(|| SyncTex::open(&pdf).ok().flatten())?;
        let used = main == source || sync.as_ref().is_some_and(|sync| sync.contains(source));
        used.then_some(Made::Pdf(pdf, sync))
    })
}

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
            let page = file.is_some_and(|file| file == path || self.made_pages.get(&path) == Some(&file));
            page || self.live_file() == Some(&*path)
        });
        let markdown = self.markdown.iter().filter(|view| view.read(cx).source() == Some(tab.entity_id()));
        let pdfs = pdfs.map(|pdf| pdf.entity_id());
        let web = web.map(|web| web.entity_id());
        pdfs.chain(web).chain(markdown.map(|view| view.entity_id())).collect()
    }

    /// 让预览显示正在写的文件，预览在哪个窗口就在哪里显示。同一个文件有几种预览时，用上次看的那一种。
    /// 刚打开的文件还没有最终的效果时，找以前渲染好的，预览区没有开也打开它。
    pub(super) fn follow_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone().filter(|tab| !tab.read(cx).reference) else { return };
        let path = tab.read(cx).path.clone();
        let last = self.watched.get(&tab.entity_id()).copied();
        // 网页面板只有一个，上次在看的网页可能已经换成别的文件的了
        if let (Some(web), Some(page)) = (&self.web, path.as_ref().and_then(|path| self.made_pages.get(path)))
            && last == Some(web.entity_id())
            && self.live.is_none()
            && web.read(cx).file().as_ref() != Some(page)
            && page.is_file()
        {
            let page = page.clone();
            return self.show_made_page(&page, window, cx);
        }
        let shown = self.shown_previews(cx);
        let candidates = self.previews_of(&tab, cx);
        let last = last.filter(|id| candidates.contains(id));
        let seen = |id: &PanelId| shown.contains(id);
        if !last.as_ref().map_or_else(|| candidates.iter().any(seen), seen)
            && let Some(id) = last.or(candidates.first().copied())
        {
            self.dock.update(cx, |dock, cx| dock.select(id, cx));
        }
        let quick = self.markdown.as_ref().map(|view| view.entity_id());
        let new = !self.looked.contains(&tab.entity_id()) && candidates.iter().all(|id| Some(*id) == quick);
        let open = self.dock.read(cx).group_in(Zone::Preview, cx).is_some();
        if let Some(path) = path.filter(|_| new || (candidates.is_empty() && open)) {
            self.show_made(tab.entity_id(), path, window, cx);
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

    /// 找以前渲染好的 PDF 或网页，不用重新渲染就能看。有几种时用最近做的。
    fn show_made(&mut self, tab: EntityId, source: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (entry, root, last) = (self.entry.clone(), self.root(cx).map(Path::to_owned), self.main.clone());
        // 网页里的脚本能读旁边的文件，要先信任；实时预览正在用网页面板
        let pages = self.live.is_none() && cx.global::<Session>().trusts(&source);
        let find = cx.background_spawn({
            let source = source.clone();
            async move {
                if is_tex_source(&source) {
                    let main = target::main_file(entry.as_deref(), Some(&source), root.as_deref(), last.as_deref());
                    let own = has_extension(&source, &["tex", "ltx"]).then(|| source.clone());
                    return main.into_iter().chain(own).find_map(|main| latex_pdf(&main, &source));
                }
                if !has_extension(&source, &["qmd", "md", "markdown"]) {
                    return None;
                }
                let made = preview::made(&source).into_iter().find(|path| pages || is_pdf(path))?;
                Some(if is_pdf(&made) { Made::Pdf(made, None) } else { Made::Page(made) })
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = find.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 已经换到别的文件了，下次换回来再找
                if this.active.as_ref().is_none_or(|now| now.entity_id() != tab) {
                    return;
                }
                this.looked.insert(tab);
                match found {
                    Some(Made::Pdf(pdf, sync)) => {
                        if !is_tex_source(&source) {
                            this.rendered_pdfs.insert(source, pdf.clone());
                        }
                        match this.pdfs.iter().find(|view| view.read(cx).path() == pdf).map(|view| view.entity_id()) {
                            Some(id) => this.dock.update(cx, |dock, cx| dock.select(id, cx)),
                            None => this.show_pdf(pdf, false, sync, window, cx),
                        }
                    }
                    Some(Made::Page(page)) if this.live.is_none() => {
                        this.made_pages.insert(source, page.clone());
                        this.show_made_page(&page, window, cx);
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn show_made_page(&mut self, page: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(page, window, cx);
        if let Some(web) = &self.web {
            let id = web.entity_id();
            self.dock.update(cx, |dock, cx| dock.select(id, cx));
        }
    }
}
