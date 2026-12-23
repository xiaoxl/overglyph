//! 编辑区和预览区。正文的标签只在编辑区，PDF、网页、预览和对比只在预览区，一组标签里不混着放。
//! 换到另一个文件时，预览区跟着显示它的预览。

use overglyph_tex::target;

use super::*;

/// 一组标签属于哪一区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Zone {
    Edit,
    Preview,
}

/// 中间的一组标签。
struct Group {
    node: NodeId,
    panels: Vec<PanelId>,
    shown: Option<PanelId>,
}

impl Workspace {
    /// 预览区里可以有的面板。
    fn previews(&self) -> impl Iterator<Item = PanelId> {
        let pdfs = self.pdfs.iter().map(|pdf| PanelId::from(pdf.entity_id()));
        let markdown = self.markdown.iter().map(|view| PanelId::from(view.entity_id()));
        let diff = self.diff.iter().map(|diff| PanelId::from(diff.entity_id()));
        pdfs.chain(markdown).chain(diff).chain(self.web.iter().map(|web| PanelId::from(web.entity_id())))
    }

    fn zone(&self, panel: PanelId) -> Zone {
        if self.previews().any(|id| id == panel) { Zone::Preview } else { Zone::Edit }
    }

    fn all_groups(&self, cx: &App) -> Vec<Group> {
        let mut found = vec![];
        if let Some(tree) = self.dock.read(cx).layout(DockPlacement::Center) {
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, active_ix } = node.kind()
                    && !panels.is_empty()
                {
                    let shown = panels.get(active_ix).copied();
                    found.push(Group { node: node.id(), panels: panels.to_vec(), shown });
                }
            });
        }
        found
    }

    /// 这一区的一组，和那一组有几个标签。
    pub(super) fn group_in(&self, zone: Zone, cx: &App) -> Option<(NodeId, usize)> {
        let groups = self.all_groups(cx);
        let mut of_zone = groups.iter().filter(|group| group.panels.iter().all(|&id| self.zone(id) == zone));
        // 预览放在最右边，所以编辑区要最后一组
        let group = match zone {
            Zone::Edit => of_zone.next_back(),
            Zone::Preview => of_zone.next(),
        };
        group.map(|group| (group.node, group.panels.len()))
    }

    /// 有标签被拖到了另一区，就放回它自己那一区。
    pub(super) fn separate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.all_groups(cx);
        for group in &groups {
            let (edit, preview): (Vec<_>, Vec<_>) =
                group.panels.iter().copied().partition(|&id| self.zone(id) == Zone::Edit);
            if edit.is_empty() || preview.is_empty() {
                continue;
            }
            // 这一组原来是哪一区的
            let zone = self.zones.get(&group.node).copied().unwrap_or(Zone::Edit);
            let (moved, home, placement) = match zone {
                Zone::Edit => (preview, Zone::Preview, Placement::Right),
                Zone::Preview => (edit, Zone::Edit, Placement::Left),
            };
            for id in moved {
                let target = match self.group_in(home, cx) {
                    Some((node, n)) => InsertTarget::Tabs { node, ix: Some(n), activate: true },
                    None => InsertTarget::Split { node: group.node, placement, size: None },
                };
                self.dock.update(cx, |dock, cx| dock.move_panel(id, target, window, cx));
            }
        }
        self.gather(window, cx);
        let zones =
            self.all_groups(cx).into_iter().filter_map(|group| Some((group.node, self.zone(*group.panels.first()?))));
        self.zones = zones.collect();
    }

    /// 新分出来的一栏夹进了另一区中间，就并回自己那一区。预览区只有这一栏时，放在哪里都行。
    fn gather(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let together = |zone| {
            let dock = self.dock.read(cx);
            dock.layout(DockPlacement::Center).is_none_or(|tree| self.together(tree.root(), zone))
        };
        if together(Zone::Edit) && together(Zone::Preview) {
            return;
        }
        let (old, new): (Vec<_>, Vec<_>) =
            self.all_groups(cx).into_iter().partition(|group| self.zones.contains_key(&group.node));
        for group in new {
            let zone = self.zone(group.panels[0]);
            let Some(home) = old.iter().find(|old| self.zone(old.panels[0]) == zone) else { continue };
            for id in group.panels {
                let target = InsertTarget::Tabs { node: home.node, ix: None, activate: true };
                self.dock.update(cx, |dock, cx| dock.move_panel(id, target, window, cx));
            }
        }
    }

    /// 这一区的各栏是不是连在一起，中间没有夹着另一区的。
    fn together(&self, node: &PaneNode, zone: Zone) -> bool {
        let PaneRef::Split { children, .. } = node.kind() else { return true };
        // 每一栏里有没有这一区的、有没有另一区的
        let kinds: Vec<_> = children
            .iter()
            .map(|child| {
                let (mut ours, mut others) = (false, false);
                child.walk(&mut |node| {
                    if let PaneRef::Tabs { panels, .. } = node.kind()
                        && let Some(&id) = panels.first()
                    {
                        if self.zone(id) == zone { ours = true } else { others = true }
                    }
                });
                (ours, others)
            })
            .collect();
        let Some(first) = kinds.iter().position(|kind| kind.0) else { return true };
        let last = kinds.iter().rposition(|kind| kind.0).unwrap_or(first);
        if first == last { self.together(&children[first], zone) } else { kinds[first..=last].iter().all(|k| !k.1) }
    }

    /// 预览区现在显示的面板。
    fn shown_preview(&self, cx: &App) -> Option<PanelId> {
        let shown = self.all_groups(cx).into_iter().filter_map(|group| group.shown);
        shown.into_iter().find(|&id| self.zone(id) == Zone::Preview)
    }

    /// 这个文件的预览，最终的效果在前。
    fn previews_of(&self, tab: &Entity<Tab>, cx: &App) -> Vec<PanelId> {
        let Some(path) = tab.read(cx).path.clone() else {
            let markdown = self.markdown.iter().filter(|view| view.read(cx).source() == Some(tab.entity_id()));
            return markdown.map(|view| view.entity_id().into()).collect();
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
        let pdfs = pdfs.map(|pdf| PanelId::from(pdf.entity_id()));
        let web = web.map(|web| PanelId::from(web.entity_id()));
        pdfs.chain(web).chain(markdown.map(|view| PanelId::from(view.entity_id()))).collect()
    }

    /// 让预览区显示正在写的文件。同一个文件有几种预览时，用上次看的那一种。
    pub(super) fn follow_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone().filter(|tab| !tab.read(cx).reference) else { return };
        let Some(shown) = self.shown_preview(cx) else { return };
        let candidates = self.previews_of(&tab, cx);
        let last = self.watched.get(&tab.entity_id()).copied().filter(|id| candidates.contains(id));
        if last.is_some_and(|last| last != shown) || !candidates.contains(&shown) {
            if let Some(id) = last.or(candidates.first().copied()) {
                self.dock.update(cx, |dock, cx| dock.select_panel(id, window, cx));
            } else if let Some(path) = tab.read(cx).path.clone().filter(|path| is_tex_source(path)) {
                self.show_built_pdf(path, window, cx);
            }
        }
    }

    /// 记住这个文件在看哪一种预览。
    pub(super) fn remember_preview(&mut self, cx: &App) {
        let shown = self.shown_preview(cx);
        // 快速预览只有一个，换文件时它跟着变，不是用户选了它
        if std::mem::replace(&mut self.previewed, shown) == shown {
            return;
        }
        if let Some(tab) = &self.active
            && let Some(shown) = shown
            && self.previews_of(tab, cx).contains(&shown)
        {
            self.watched.insert(tab.entity_id(), shown);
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
