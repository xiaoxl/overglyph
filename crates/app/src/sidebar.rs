//! 侧栏：文件树和大纲。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel, PanelControl, PanelEvent};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{Msg, t};
use overglyph_core::folder::{self, Entry};
use overglyph_core::outline::Heading;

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
    /// 正在输入名字的那一行。
    editing: Option<Editing>,
    _subscription: Subscription,
}

/// 新建或改名：在树里直接输入名字。
struct Editing {
    dir: PathBuf,
    /// 改名时是原来的位置。
    old: Option<PathBuf>,
    is_dir: bool,
    /// 树上的编号。
    id: Option<SharedString>,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// 用户在文件树里做的事。
pub enum FilesEvent {
    /// 要在这个文件夹里新建，请调用 [`Files::edit_new`]。
    AskCreate(PathBuf, bool),
    /// 要改名，请调用 [`Files::edit_name`]。
    AskRename(PathBuf),
    /// 名字输好了，新建文件；后一项为真时是文件夹。
    Create(PathBuf, bool),
    /// 把前一个改成后一个。
    Rename(PathBuf, PathBuf),
    /// 名字不能用。
    BadName(String),
    /// 删除文件或文件夹。
    Delete(PathBuf),
    /// 在系统的文件管理器里显示。
    Reveal(PathBuf),
    /// 复制路径。
    CopyPath(PathBuf),
    /// 展开着的文件夹可能变了。
    Listed,
    /// 打开文件。
    Open(PathBuf),
    /// 指定这个文件为 LaTeX 主文件。
    SetMain(PathBuf),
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
            editing: None,
            _subscription: subscription,
        }
    }

    /// 打开着的文件夹。
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// 正在显示内容的文件夹。
    pub fn shown(&self) -> impl Iterator<Item = PathBuf> {
        // 参考的文件夹展开了才读
        let roots = if self.references { &[][..] } else { &self.roots[..] };
        roots.iter().chain(&self.expanded).cloned().collect::<Vec<_>>().into_iter()
    }

    /// 在 `dir` 里新建，让用户输入名字。
    pub fn edit_new(&mut self, dir: PathBuf, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.roots.contains(&dir) && self.expanded.insert(dir.clone()) {
            self.list(vec![dir.clone()], cx);
        }
        self.edit(dir, None, is_dir, window, cx);
    }

    /// 让用户输入新名字。
    pub fn edit_name(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = path.parent().map(Path::to_owned) else { return };
        let is_dir = path.is_dir();
        self.edit(dir, Some(path), is_dir, window, cx);
    }

    fn edit(&mut self, dir: PathBuf, old: Option<PathBuf>, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let name = old.as_deref().map(display_name).unwrap_or_default();
        // 改文件名时通常不改扩展名
        let stem = old.as_deref().filter(|_| !is_dir).and_then(Path::file_stem).map_or(name.len(), |s| s.len());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.set_selected_range(0..stem, cx);
        });
        let subscription = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_edit(cx);
            }
        });
        self.editing = Some(Editing { dir, old, is_dir, id: None, input, _subscription: subscription });
        self.rebuild(cx);
    }

    /// 输入完了。没有写名字或没有改就算取消。
    fn finish_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.take() else { return };
        let name = edit.input.read(cx).value().to_string();
        let same = edit.old.as_deref().is_some_and(|old| display_name(old) == name);
        if !name.is_empty() && !same {
            let path = edit.dir.join(&name);
            cx.emit(match edit.old {
                _ if !folder::valid_name(&name) => FilesEvent::BadName(name),
                Some(old) => FilesEvent::Rename(old, path),
                None => FilesEvent::Create(path, edit.is_dir),
            });
        }
        self.rebuild(cx);
    }

    /// 文件夹改名以后，里面展开着的还是展开的。
    pub fn moved(&mut self, moved: &dyn Fn(&Path) -> Option<PathBuf>, cx: &mut Context<Self>) {
        self.expanded = self.expanded.drain().map(|path| moved(&path).unwrap_or(path)).collect();
        self.refresh(cx);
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
        self.list(self.shown().collect(), cx);
    }

    fn list(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        cx.emit(FilesEvent::Listed);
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
        let nodes = self.nodes(self.listed.get(dir).cloned().unwrap_or_default());
        let Some(edit) = self.editing.as_mut().filter(|edit| edit.old.is_none() && edit.dir == dir) else {
            return nodes;
        };
        let id = SharedString::from("new");
        edit.id = Some(id.clone());
        std::iter::once(TreeItem::new(id, "")).chain(nodes).collect()
    }

    fn nodes(&mut self, entries: Vec<Entry>) -> Vec<TreeItem> {
        entries
            .into_iter()
            .map(|e| {
                let id = SharedString::from(format!("{}", self.paths.len()));
                self.paths.insert(id.clone(), e.path.clone());
                if let Some(edit) = self.editing.as_mut().filter(|edit| edit.old.as_ref() == Some(&e.path)) {
                    edit.id = Some(id.clone());
                }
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
        } else {
            if !is_dir && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("tex")) {
                found.push(command(Msg::FilesSetMain, FilesEvent::SetMain));
            }
            let dir = if is_dir { Some(path) } else { path.parent() }.unwrap_or(path).to_owned();
            for (msg, new_dir) in [(Msg::FilesNewFile, false), (Msg::FilesNewFolder, true)] {
                let dir = dir.clone();
                found.push((msg, Box::new(move || FilesEvent::AskCreate(dir.clone(), new_dir))));
            }
            found.push(command(Msg::FilesRename, FilesEvent::AskRename));
            found.push(command(Msg::FilesDelete, FilesEvent::Delete));
        }
        found.push(command(Msg::FilesReveal, FilesEvent::Reveal));
        found.push(command(Msg::FilesCopyPath, FilesEvent::CopyPath));
        found
    }

    /// 在项目文件夹里新建的按钮。
    fn new_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = [
            ("new-file", "icons/file-plus.svg", Msg::FilesNewFile, false),
            ("new-folder", "icons/folder-plus.svg", Msg::FilesNewFolder, true),
        ];
        h_flex().flex_none().justify_end().px_1().pt_1().children(buttons.map(|(id, icon, tip, is_dir)| {
            let button = Button::new(id).ghost().xsmall().icon(Icon::empty().path(icon)).tooltip(t(tip));
            button.on_click(cx.listener(move |this, _, window, cx| {
                if let Some(root) = this.roots.first().cloned() {
                    this.edit_new(root, is_dir, window, cx);
                }
            }))
        }))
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
        let editing = self.editing.as_ref().and_then(|edit| Some((edit.id.clone()?, edit.input.clone(), edit.is_dir)));
        let base = if self.references { base } else { base.child(self.new_buttons(cx)) };
        let base = base.on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" && this.editing.take().is_some() {
                this.rebuild(cx);
            }
        }));
        base.child(
            tree(&self.tree, move |ix, entry, _, _, _| {
                let item = entry.item().clone();
                let icon = match (entry.is_folder(), entry.is_expanded()) {
                    (true, true) => IconName::FolderOpen,
                    (true, false) => IconName::Folder,
                    _ => IconName::File,
                };
                let this = this.clone();
                if let Some((_, input, is_dir)) = editing.as_ref().filter(|(id, ..)| *id == item.id) {
                    let icon = Icon::new(if *is_dir { IconName::Folder } else { IconName::File }).small();
                    let name = div().flex_1().min_w_0().child(Input::new(input).xsmall());
                    let row = ListItem::new(ix).py_0p5().pl(px(8. + 14. * entry.depth() as f32)).pr_1();
                    return row.child(h_flex().gap_1p5().child(icon).child(name));
                }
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
            .flex_1()
            .min_h_0(),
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
