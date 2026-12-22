//! 侧栏：文件树和大纲。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::dock::{BasePanel, Panel, PanelControl, PanelEvent};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, t};
use latexmd_core::folder::{self, Entry};
use latexmd_core::outline::Heading;

/// 文件树。
pub struct Files {
    focus: FocusHandle,
    root: Option<PathBuf>,
    tree: Entity<TreeState>,
    /// 读过的文件夹。
    listed: HashMap<PathBuf, Vec<Entry>>,
    expanded: HashSet<PathBuf>,
    /// 树上的编号对应的路径：文件名不一定是 UTF-8，不能从编号变回来。
    paths: HashMap<SharedString, PathBuf>,
    _subscription: Subscription,
}

/// 用户点了一个文件。
pub struct OpenPath(pub PathBuf);

impl EventEmitter<OpenPath> for Files {}
impl EventEmitter<PanelEvent> for Files {}

impl Files {
    /// 还没有打开文件夹的文件树。
    pub fn new(cx: &mut Context<Self>) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let subscription = cx.subscribe(&tree, |this, _, event, cx| match event {
            TreeEvent::Expanded(id) => {
                if let Some(path) = this.paths.get(id).cloned() {
                    this.expanded.insert(path.clone());
                    this.list(vec![path], cx);
                }
            }
            TreeEvent::Collapsed(id) => {
                if let Some(path) = this.paths.get(id) {
                    this.expanded.remove(path);
                }
            }
        });
        Files {
            focus: cx.focus_handle(),
            root: None,
            tree,
            listed: HashMap::new(),
            expanded: HashSet::new(),
            paths: HashMap::new(),
            _subscription: subscription,
        }
    }

    /// 打开着的文件夹。
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// 换成另一个文件夹。
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.listed.clear();
        self.expanded.clear();
        self.root = Some(root);
        self.rebuild(cx);
        self.refresh(cx);
    }

    /// 重新读展开着的文件夹。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let dirs = self.root.iter().chain(&self.expanded).cloned().collect();
        self.list(dirs, cx);
    }

    fn list(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move {
            // 读不了的（没有权限、已经删除）当成空的
            dirs.into_iter().map(|d| (folder::list(&d).unwrap_or_default(), d)).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                let mut changed = false;
                for (entries, dir) in found {
                    // 等的时候可能已经换了文件夹
                    if this.root.as_ref().is_some_and(|r| dir.starts_with(r)) && this.listed.get(&dir) != Some(&entries)
                    {
                        this.listed.insert(dir, entries);
                        changed = true;
                    }
                }
                if changed {
                    this.rebuild(cx);
                }
            });
        })
        .detach();
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.paths.clear();
        let items = self.root.clone().map_or_else(Vec::new, |root| self.items(&root));
        self.tree.update(cx, |tree, cx| tree.set_items(items, cx));
        cx.notify();
    }

    fn items(&mut self, dir: &Path) -> Vec<TreeItem> {
        let entries = self.listed.get(dir).cloned().unwrap_or_default();
        entries
            .into_iter()
            .map(|e| {
                let id = SharedString::from(format!("{}", self.paths.len()));
                self.paths.insert(id.clone(), e.path.clone());
                let item = TreeItem::new(id, e.name);
                if !e.is_dir {
                    return item;
                }
                let open = self.expanded.contains(&e.path);
                let children = if open { self.items(&e.path) } else { vec![] };
                item.folder(true).expanded(open).children(children)
            })
            .collect()
    }

    fn open(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if let Some(path) = self.paths.get(id) {
            cx.emit(OpenPath(path.clone()));
        }
    }
}

/// 侧栏里还没有内容时的一行说明。
fn hint(text: &'static str, cx: &App) -> Div {
    div().p_3().text_sm().text_color(cx.theme().muted_foreground).child(text)
}

impl Focusable for Files {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// 侧栏的面板都不能关、不能放大。
macro_rules! side_panel {
    ($panel:ty, $name:literal, $title:expr) => {
        impl BasePanel for $panel {
            fn panel_name(&self) -> &'static str {
                $name
            }

            fn closable(&self, _: &App) -> bool {
                false
            }

            fn zoomable(&self, _: &App) -> bool {
                false
            }
        }

        impl Panel for $panel {
            fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                $title(self)
            }

            fn zoom_control(&self, _: &App) -> Option<PanelControl> {
                None
            }

            fn inner_padding(&self, _: &App) -> bool {
                false
            }
        }
    };
}

side_panel!(Files, "Files", |this: &Files| {
    let name = this.root.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
    name.map_or(SharedString::from(t(Msg::PanelFiles)), SharedString::from)
});
side_panel!(Outline, "Outline", |_: &Outline| t(Msg::PanelOutline));

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let base = div().size_full().track_focus(&self.focus);
        if self.root.is_none() {
            return base.child(hint(t(Msg::FilesEmpty), cx));
        }
        base.child(
            tree(&self.tree, move |ix, entry, _, _, _| {
                let item = entry.item().clone();
                let icon = match (entry.is_folder(), entry.is_expanded()) {
                    (true, true) => IconName::FolderOpen,
                    (true, false) => IconName::Folder,
                    _ => IconName::File,
                };
                let this = this.clone();
                ListItem::new(ix)
                    .py_0p5()
                    .pl(px(8. + 14. * entry.depth() as f32))
                    .text_sm()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(Icon::new(icon).small())
                            .child(div().truncate().child(item.label.clone())),
                    )
                    .when(!entry.is_folder(), |row| {
                        row.on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.open(&item.id, cx));
                        })
                    })
            })
            .size_full(),
        )
    }
}

/// 大纲。
pub struct Outline {
    focus: FocusHandle,
    headings: Vec<Heading>,
}

/// 用户点了一个标题，要跳到这一行。
pub struct GoToLine(pub usize);

impl EventEmitter<GoToLine> for Outline {}
impl EventEmitter<PanelEvent> for Outline {}

impl Outline {
    /// 空的大纲。
    pub fn new(cx: &mut Context<Self>) -> Self {
        Outline { focus: cx.focus_handle(), headings: vec![] }
    }

    /// 现在的标题。
    pub fn headings(&self) -> &[Heading] {
        &self.headings
    }

    /// 换成新的标题。
    pub fn set(&mut self, headings: Vec<Heading>, cx: &mut Context<Self>) {
        if self.headings != headings {
            self.headings = headings;
            cx.notify();
        }
    }
}

impl Focusable for Outline {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Outline {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = v_flex().size_full().track_focus(&self.focus);
        if self.headings.is_empty() {
            return base.child(hint(t(Msg::OutlineEmpty), cx));
        }
        let top = self.headings.iter().map(|h| h.level).min().unwrap_or_default();
        base.child(
            uniform_list(
                "outline",
                self.headings.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|ix| {
                            let Heading { level, title, line } = this.headings[ix].clone();
                            ListItem::new(ix)
                                .py_0p5()
                                .pl(px(8. + 12. * f32::from(level - top)))
                                .text_sm()
                                .child(div().truncate().child(title))
                                .on_click(cx.listener(move |_, _, _, cx| cx.emit(GoToLine(line))))
                        })
                        .collect()
                }),
            )
            .size_full(),
        )
    }
}
