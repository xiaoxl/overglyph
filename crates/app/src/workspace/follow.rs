//! When a file is opened or switched to, the preview area shows its preview; results rendered earlier are shown
//! directly.

use overglyph_quarto::preview;
use overglyph_tex::target;

use super::*;

/// A rendered result that was found.
enum Made {
    Pdf(PathBuf, Option<SyncTex>),
    Page(PathBuf),
}

/// The PDF built earlier from `source`. `main` is a guess; it only counts if it really used `source`.
fn latex_pdf(main: &Path, source: &Path) -> Option<Made> {
    let name = Path::new(main.file_name()?).with_extension("pdf");
    let folder = main.parent()?;
    let out = overglyph_tex::quicktex::rc::out(main);
    [folder.join(out).join(&name), folder.join(&name)].into_iter().find_map(|pdf| {
        let sync = pdf.is_file().then(|| SyncTex::open(&pdf).ok().flatten())?;
        let used = main == source || sync.as_ref().is_some_and(|sync| sync.contains(source));
        used.then_some(Made::Pdf(pdf, sync))
    })
}

impl Workspace {
    /// The previews being shown in all windows.
    fn shown_previews(&self, cx: &App) -> Vec<PanelId> {
        let groups = self.dock.read(cx).groups(cx);
        groups.into_iter().filter(|group| group.zone == Zone::Preview).filter_map(|group| group.shown).collect()
    }

    /// This file's previews, the final output first.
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

    /// Makes the preview show the file being written, in whichever window the preview is. When a file has several kinds
    /// of preview, the one viewed last is used. When a file was just opened and has no final output yet, looks for
    /// results rendered earlier and opens the preview area for them even if it was closed.
    pub(super) fn follow_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone().filter(|tab| !tab.read(cx).reference) else { return };
        let path = tab.read(cx).path.clone();
        let last = self.watched.get(&tab.entity_id()).copied();
        // There is only one web panel; the page viewed last may have been replaced by another file's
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

    /// Remembers which kind of preview is being viewed for this file.
    pub(super) fn remember_preview(&mut self, cx: &App) {
        let shown = self.shown_previews(cx);
        // There is only one quick preview and it changes along with the file; that is not the user choosing it
        let before = std::mem::replace(&mut self.previewed, shown);
        let new = self.previewed.iter().find(|id| !before.contains(id)).copied();
        if let (Some(tab), Some(new)) = (&self.active, new)
            && self.previews_of(tab, cx).contains(&new)
        {
            self.watched.insert(tab.entity_id(), new);
        }
    }

    /// Looks for a PDF or web page rendered earlier, which can be viewed without rendering again. When there are
    /// several kinds, uses the newest.
    fn show_made(&mut self, tab: EntityId, source: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (entry, root, last) = (self.entry.clone(), self.root(cx).map(Path::to_owned), self.main.clone());
        // Scripts in a page can read the files next to it, so it must be trusted first; the live preview is using the
        // web panel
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
                // Already switched to another file; look again when switching back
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
