//! 侧栏：文件树和大纲。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::button::Button;
use gpui_kit::component::dock::{BasePanel, Panel, PanelControl, PanelEvent};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, t};
use triscript_core::folder::{self, Entry};
use triscript_core::outline::Heading;

/// 文件树：当前项目，或者参考。
pub struct Files {
    focus: FocusHandle,
    /// 是不是参考。参考可以有几个文件夹，每个是一个可以折叠的节点。
    references: bool,
    roots: Vec<PathBuf>,
    tree: Entity<TreeState>,
    /// 读过的文件夹。
    listed: HashMap<PathBuf, Vec<Entry>>,
    expanded: HashSet<PathBuf>,
    /// 树上的编号对应的路径：文件名不一定是 UTF-8，不能从编号变回来。
    paths: HashMap<SharedString, PathBuf>,
    _subscription: Subscription,
}

/// 用户在文件树里做的事。
pub enum FilesEvent {
    /// 打开文件。
    Open(PathBuf),
    /// 在旁边打开文件。
    OpenBeside(PathBuf),
    /// 把文件复制到当前项目。
    CopyToProject(PathBuf),
    /// 在新窗口把文件夹作为项目打开。
    OpenAsProject(PathBuf),
    /// 选择文件夹，加进参考。
    AskReference,
    /// 把拖进来的加进参考。
    AddReferences(Vec<PathBuf>),
    /// 不再参考这个文件夹。
    RemoveReference(PathBuf),
}

/// 点菜单时才造出事件。
type MakeEvent = Box<dyn Fn() -> FilesEvent>;

impl EventEmitter<FilesEvent> for Files {}
impl EventEmitter<PanelEvent> for Files {}

impl Files {
    /// 还没有文件夹的文件树。
    pub fn new(references: bool, cx: &mut Context<Self>) -> Self {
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
            references,
            roots: vec![],
            tree,
            listed: HashMap::new(),
            expanded: HashSet::new(),
            paths: HashMap::new(),
            _subscription: subscription,
        }
    }

    /// 打开着的文件夹。
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// 换成另一些文件夹。
    pub fn set_roots(&mut self, roots: Vec<PathBuf>, cx: &mut Context<Self>) {
        let kept = |path: &PathBuf| roots.iter().any(|r| path.starts_with(r));
        self.listed.retain(|path, _| kept(path));
        self.expanded.retain(kept);
        self.roots = roots;
        self.rebuild(cx);
        self.refresh(cx);
    }

    /// 重新读展开着的文件夹。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // 参考的文件夹展开了才读
        let shown = if self.references { &[][..] } else { &self.roots[..] };
        let dirs = shown.iter().chain(&self.expanded).cloned().collect();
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
                    if this.roots.iter().any(|r| dir.starts_with(r)) && this.listed.get(&dir) != Some(&entries) {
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
        let items = if self.references {
            let entry = |path: &PathBuf| Entry { name: display_name(path), path: path.clone(), is_dir: true };
            let roots = self.roots.iter().map(entry).collect();
            self.nodes(roots)
        } else {
            self.roots.clone().iter().flat_map(|root| self.items(root)).collect()
        };
        self.tree.update(cx, |tree, cx| tree.set_items(items, cx));
        cx.notify();
    }

    fn items(&mut self, dir: &Path) -> Vec<TreeItem> {
        self.nodes(self.listed.get(dir).cloned().unwrap_or_default())
    }

    fn nodes(&mut self, entries: Vec<Entry>) -> Vec<TreeItem> {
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

    /// 右键菜单里的命令。
    fn commands(&self, path: &Path, is_dir: bool) -> Vec<(Msg, MakeEvent)> {
        let command = |msg: Msg, make: fn(PathBuf) -> FilesEvent| -> (Msg, MakeEvent) {
            let path = path.to_owned();
            (msg, Box::new(move || make(path.clone())))
        };
        let mut found = vec![];
        if !is_dir {
            found.push(command(Msg::FilesOpen, FilesEvent::Open));
            found.push(command(Msg::FilesOpenBeside, FilesEvent::OpenBeside));
        }
        if self.references {
            if is_dir {
                found.push(command(Msg::FilesOpenAsProject, FilesEvent::OpenAsProject));
            } else {
                found.push(command(Msg::FilesCopyToProject, FilesEvent::CopyToProject));
            }
            if self.roots.iter().any(|r| r == path) {
                found.push(command(Msg::FilesRemoveReference, FilesEvent::RemoveReference));
            }
        }
        found
    }

    fn open(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if let Some(path) = self.paths.get(id) {
            cx.emit(FilesEvent::Open(path.clone()));
        }
    }
}

/// 显示给用户的名字；没有文件名的（例如 `C:\\`）显示整个路径。
pub fn display_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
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
    match &this.roots[..] {
        _ if this.references => SharedString::from(t(Msg::PanelReferences)),
        [root, ..] => display_name(root).into(),
        [] => t(Msg::PanelFiles).into(),
    }
});
side_panel!(Outline, "Outline", |_: &Outline| t(Msg::PanelOutline));

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let base = v_flex().size_full().track_focus(&self.focus);
        let base = if self.references {
            // 拖到这里的文件夹是参考，拖到别处的才是换项目
            base.on_drop(cx.listener(|_, paths: &ExternalPaths, _, cx| {
                cx.emit(FilesEvent::AddReferences(paths.paths().to_vec()));
            }))
        } else {
            base
        };
        if self.roots.is_empty() {
            if !self.references {
                return base.child(hint(t(Msg::FilesEmpty), cx));
            }
            let add = Button::new("add-reference").small().label(t(Msg::CommandAddReference));
            let add = add.on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::AskReference)));
            return base.child(hint(t(Msg::FilesNoReferences), cx)).child(h_flex().px_3().child(add));
        }
        let menu_owner = this.clone();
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
            .context_menu(move |_, entry, menu, _, cx| {
                let Some(files) = menu_owner.upgrade() else { return menu };
                let this = files.read(cx);
                let Some(path) = this.paths.get(&entry.item().id) else { return menu };
                this.commands(path, entry.is_folder()).into_iter().fold(menu, |menu, (msg, event)| {
                    let files = menu_owner.clone();
                    menu.item(PopupMenuItem::new(t(msg)).on_click(move |_, _, cx| {
                        let _ = files.update(cx, |_, cx| cx.emit(event()));
                    }))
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
