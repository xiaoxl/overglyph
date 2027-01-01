//! The sidebar: file tree and outline. The file tree has two sections, the project on top and the references pinned at
//! the bottom, each scrolling on its own.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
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
use overglyph_core::project::Section;

use crate::actions::{ShowFiles, with_keys};
use crate::dock::{Panel, Zone};

/// The height of a row. Fixed, because we need to know how tall the references section is.
const ROW: Rems = Rems(27. / 16.);

/// The file tree.
pub struct Files {
    focus: FocusHandle,
    /// The current project.
    root: Option<PathBuf>,
    /// The reference folders, each a collapsible node.
    references: Vec<PathBuf>,
    folded: Vec<Section>,
    /// The project section.
    tree: Entity<TreeState>,
    /// The references section.
    below: Entity<TreeState>,
    /// Folders that have been read.
    listed: HashMap<PathBuf, Vec<Entry>>,
    expanded: HashSet<PathBuf>,
    /// The path for each id in the tree: file names are not always UTF-8, so the id can't be turned back into a path.
    rows: HashMap<SharedString, Row>,
    /// The row where a name is being typed.
    editing: Option<Editing>,
    _subscriptions: [Subscription; 2],
}

/// A row in the tree.
#[derive(Clone)]
struct Row {
    path: PathBuf,
    is_dir: bool,
    /// Whether it is in the references section.
    reference: bool,
}

/// The tree ids of the two section titles.
const PROJECT: &str = "project";
const REFERENCES: &str = "references";

fn section(id: &str) -> Option<Section> {
    match id {
        PROJECT => Some(Section::Project),
        REFERENCES => Some(Section::References),
        _ => None,
    }
}

/// Creating or renaming: the name is typed directly in the tree.
struct Editing {
    dir: PathBuf,
    /// The original location when renaming.
    old: Option<PathBuf>,
    is_dir: bool,
    /// The id in the tree.
    id: Option<SharedString>,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// What the user did in the file tree.
pub enum FilesEvent {
    /// Wants to create something in this folder; call [`Files::edit_new`].
    AskCreate(PathBuf, bool),
    /// Wants to rename; call [`Files::edit_name`].
    AskRename(PathBuf),
    /// The name has been entered, create the file; a folder if the second field is true.
    Create(PathBuf, bool),
    /// Rename the first to the second.
    Rename(PathBuf, PathBuf),
    /// The name can't be used.
    BadName(String),
    /// Delete a file or folder.
    Delete(PathBuf),
    /// Show it in the system's file manager.
    Reveal(PathBuf),
    /// Copy the path.
    CopyPath(PathBuf),
    /// The expanded folders may have changed.
    Listed,
    /// Open a file.
    Open(PathBuf),
    /// Make this file the main LaTeX file.
    SetMain(PathBuf),
    /// Open a file beside the current one.
    OpenBeside(PathBuf),
    /// Copy a file into the current project.
    CopyToProject(PathBuf),
    /// Open a folder as a project in a new window.
    OpenAsProject(PathBuf),
    /// Choose a folder to add to the references.
    AskReference,
    /// Add the dropped items to the references.
    AddReferences(Vec<PathBuf>),
    /// Stop using this folder as a reference.
    RemoveReference(PathBuf),
    /// A section was folded or unfolded.
    Folded,
}

/// Creates the event only when the menu item is clicked.
type MakeEvent = Box<dyn Fn() -> FilesEvent>;

impl EventEmitter<FilesEvent> for Files {}

impl Files {
    /// A file tree with no folder yet.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tree, below) = (cx.new(|cx| TreeState::new(cx)), cx.new(|cx| TreeState::new(cx)));
        let subscriptions = [&tree, &below].map(|tree| cx.subscribe(tree, Self::on_tree));
        Files {
            focus: cx.focus_handle(),
            root: None,
            references: vec![],
            folded: vec![],
            tree,
            below,
            listed: HashMap::new(),
            expanded: HashSet::new(),
            rows: HashMap::new(),
            editing: None,
            _subscriptions: subscriptions,
        }
    }

    fn on_tree(&mut self, tree: Entity<TreeState>, event: &TreeEvent, cx: &mut Context<Self>) {
        let (TreeEvent::Expanded(id) | TreeEvent::Collapsed(id)) = event;
        let open = matches!(event, TreeEvent::Expanded(_));
        self.select_only(&tree, cx);
        cx.notify();
        if let Some(section) = section(id) {
            self.fold(section, !open, cx);
            return cx.emit(FilesEvent::Folded);
        }
        let Some(row) = self.rows.get(id).cloned() else { return };
        if open {
            self.expanded.insert(row.path.clone());
            self.list(vec![row.path], cx);
        } else {
            self.expanded.remove(&row.path);
        }
    }

    /// Keeps only one selection across the two sections.
    fn select_only(&self, tree: &Entity<TreeState>, cx: &mut Context<Self>) {
        let other = if *tree == self.tree { &self.below } else { &self.tree };
        other.update(cx, |other, cx| other.set_selected_index(None, cx));
    }

    /// How many rows the references section has now.
    fn rows_below(&self) -> usize {
        fn count(files: &Files, path: &Path) -> usize {
            let inside = files.listed.get(path).filter(|_| files.expanded.contains(path));
            let each = |entry: &Entry| if entry.is_dir { count(files, &entry.path) } else { 1 };
            1 + inside.into_iter().flatten().map(each).sum::<usize>()
        }
        let open = !self.folded.contains(&Section::References);
        1 + self.references.iter().filter(|_| open).map(|path| count(self, path)).sum::<usize>()
    }

    /// The current project's folder.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// The reference folders.
    pub fn references(&self) -> &[PathBuf] {
        &self.references
    }

    /// The sections that are folded.
    pub fn folded(&self) -> impl Iterator<Item = Section> {
        self.folded.iter().copied()
    }

    /// Folds or unfolds a section.
    pub fn fold(&mut self, section: Section, folded: bool, cx: &mut Context<Self>) {
        if self.folded.contains(&section) != folded {
            self.folded.retain(|other| *other != section);
            self.folded.extend(folded.then_some(section));
            self.rebuild(cx);
        }
    }

    /// The folders whose contents are being shown. Reference folders are only read once expanded.
    pub fn shown(&self) -> impl Iterator<Item = PathBuf> {
        self.root.iter().chain(&self.expanded).cloned().collect::<Vec<_>>().into_iter()
    }

    /// Creates something in `dir`, letting the user type the name.
    pub fn edit_new(&mut self, dir: PathBuf, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.fold(Section::Project, false, cx);
        if self.root.as_ref() != Some(&dir) && self.expanded.insert(dir.clone()) {
            self.list(vec![dir.clone()], cx);
        }
        self.edit(dir, None, is_dir, window, cx);
    }

    /// Lets the user type a new name.
    pub fn edit_name(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = path.parent().map(Path::to_owned) else { return };
        let is_dir = path.is_dir();
        self.edit(dir, Some(path), is_dir, window, cx);
    }

    fn edit(&mut self, dir: PathBuf, old: Option<PathBuf>, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        let name = old.as_deref().map(display_name).unwrap_or_default();
        // Renaming a file usually keeps its extension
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

    /// Typing is finished. An empty or unchanged name counts as cancelling.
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

    /// After a folder is renamed, whatever was expanded inside it stays expanded.
    pub fn moved(&mut self, moved: &dyn Fn(&Path) -> Option<PathBuf>, cx: &mut Context<Self>) {
        self.expanded = self.expanded.drain().map(|path| moved(&path).unwrap_or(path)).collect();
        self.refresh(cx);
    }

    /// Switches to another project.
    pub fn enter(&mut self, root: PathBuf, references: Vec<PathBuf>, folded: &[Section], cx: &mut Context<Self>) {
        self.root = Some(root);
        self.folded = folded.iter().copied().filter(|section| *section != Section::Outline).collect();
        self.set_references(references, cx);
    }

    /// Replaces the reference folders with these.
    pub fn set_references(&mut self, references: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.references = references;
        let mut listed = std::mem::take(&mut self.listed);
        listed.retain(|path, _| self.contains(path));
        self.listed = listed;
        let mut expanded = std::mem::take(&mut self.expanded);
        expanded.retain(|path| self.contains(path));
        self.expanded = expanded;
        self.rebuild(cx);
        self.refresh(cx);
    }

    fn contains(&self, path: &Path) -> bool {
        self.root.iter().chain(&self.references).any(|root| path.starts_with(root))
    }

    /// Reads the expanded folders again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.list(self.shown().collect(), cx);
    }

    fn list(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        cx.emit(FilesEvent::Listed);
        let work = cx.background_spawn(async move {
            // Folders that can't be read (no permission, already deleted) count as empty
            dirs.into_iter().map(|d| (folder::list(&d).unwrap_or_default(), d)).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                let mut changed = false;
                for (entries, dir) in found {
                    // The folder may have been switched while waiting
                    if this.contains(&dir) && this.listed.get(&dir) != Some(&entries) {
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
        self.rows.clear();
        let mut sections = vec![];
        if let Some(root) = self.root.clone() {
            sections.push((PROJECT, display_name(&root), Section::Project, self.items(&root, false)));
            let entry = |path: &PathBuf| Entry { name: display_name(path), path: path.clone(), is_dir: true };
            let folders = self.references.iter().map(entry).collect();
            let name = t(Msg::PanelReferences).to_owned();
            sections.push((REFERENCES, name, Section::References, self.nodes(folders, true)));
        }
        let mut items = sections.into_iter().map(|(id, name, section, children)| {
            TreeItem::new(id, name).folder(true).expanded(!self.folded.contains(&section)).children(children)
        });
        let (above, below): (Vec<_>, Vec<_>) = (items.next().into_iter().collect(), items.collect());
        self.tree.update(cx, |tree, cx| tree.set_items(above, cx));
        self.below.update(cx, |tree, cx| tree.set_items(below, cx));
        cx.notify();
    }

    fn items(&mut self, dir: &Path, reference: bool) -> Vec<TreeItem> {
        let nodes = self.nodes(self.listed.get(dir).cloned().unwrap_or_default(), reference);
        let editing = self.editing.as_mut().filter(|edit| !reference && edit.old.is_none() && edit.dir == dir);
        let Some(edit) = editing else { return nodes };
        let id = SharedString::from("new");
        edit.id = Some(id.clone());
        std::iter::once(TreeItem::new(id, "")).chain(nodes).collect()
    }

    fn nodes(&mut self, entries: Vec<Entry>, reference: bool) -> Vec<TreeItem> {
        entries
            .into_iter()
            .map(|e| {
                let id = SharedString::from(self.rows.len().to_string());
                self.rows.insert(id.clone(), Row { path: e.path.clone(), is_dir: e.is_dir, reference });
                let renaming = |edit: &&mut Editing| !reference && edit.old.as_ref() == Some(&e.path);
                if let Some(edit) = self.editing.as_mut().filter(renaming) {
                    edit.id = Some(id.clone());
                }
                let item = TreeItem::new(id, e.name);
                if !e.is_dir {
                    return item;
                }
                let open = self.expanded.contains(&e.path);
                let children = if open { self.items(&e.path, reference) } else { vec![] };
                item.folder(true).expanded(open).children(children)
            })
            .collect()
    }

    /// The commands in the context menu.
    fn commands(&self, id: &str) -> Vec<(Msg, MakeEvent)> {
        let on_root = id == PROJECT;
        let row = match (section(id), &self.root) {
            (Some(Section::References), _) => {
                return vec![(Msg::CommandAddReference, Box::new(|| FilesEvent::AskReference))];
            }
            (Some(_), Some(root)) => Row { path: root.clone(), is_dir: true, reference: false },
            _ => match self.rows.get(id) {
                Some(row) => row.clone(),
                None => return vec![],
            },
        };
        let (path, is_dir) = (&*row.path, row.is_dir);
        let command = |msg: Msg, make: fn(PathBuf) -> FilesEvent| -> (Msg, MakeEvent) {
            let path = path.to_owned();
            (msg, Box::new(move || make(path.clone())))
        };
        let mut found = vec![];
        if !is_dir {
            found.push(command(Msg::FilesOpen, FilesEvent::Open));
            found.push(command(Msg::FilesOpenBeside, FilesEvent::OpenBeside));
        }
        if row.reference {
            if is_dir {
                found.push(command(Msg::FilesOpenAsProject, FilesEvent::OpenAsProject));
            } else {
                found.push(command(Msg::FilesCopyToProject, FilesEvent::CopyToProject));
            }
            if self.references.iter().any(|r| r == path) {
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
            if !on_root {
                found.push(command(Msg::FilesRename, FilesEvent::AskRename));
                found.push(command(Msg::FilesDelete, FilesEvent::Delete));
            }
        }
        found.push(command(Msg::FilesReveal, FilesEvent::Reveal));
        found.push(command(Msg::FilesCopyPath, FilesEvent::CopyPath));
        found
    }

    /// The buttons to the right of a section title.
    fn buttons(this: &WeakEntity<Self>, section: Section) -> impl IntoElement {
        type Press = fn(&mut Files, &mut Window, &mut Context<Files>);
        fn create(files: &mut Files, is_dir: bool, window: &mut Window, cx: &mut Context<Files>) {
            if let Some(root) = files.root.clone() {
                files.edit_new(root, is_dir, window, cx);
            }
        }
        let buttons: Vec<(&str, &str, Msg, Press)> = if section == Section::Project {
            vec![
                ("new-file", "icons/file-plus.svg", Msg::FilesNewFile, |files, window, cx| {
                    create(files, false, window, cx);
                }),
                ("new-folder", "icons/folder-plus.svg", Msg::FilesNewFolder, |files, window, cx| {
                    create(files, true, window, cx);
                }),
            ]
        } else {
            let ask: Press = |_, _, cx| cx.emit(FilesEvent::AskReference);
            vec![("add-reference", "icons/plus.svg", Msg::CommandAddReference, ask)]
        };
        h_flex().flex_none().children(buttons.into_iter().map(|(id, icon, tip, press)| {
            let button = Button::new(id).ghost().xsmall().icon(Icon::empty().path(icon)).tooltip(t(tip));
            let this = this.clone();
            button.on_click(move |_, window, cx| {
                // Don't fold this section at the same time
                cx.stop_propagation();
                let _ = this.update(cx, |files, cx| press(files, window, cx));
            })
        }))
    }

    fn open(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(id).cloned() {
            let tree = if row.reference { &self.below } else { &self.tree };
            self.select_only(&tree.clone(), cx);
            cx.emit(FilesEvent::Open(row.path.clone()));
        }
    }
}

/// The name shown to the user; paths without a file name (such as `C:\\`) are shown in full.
pub fn display_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// A one-line hint for when the sidebar has nothing to show yet.
fn hint(text: &'static str, cx: &App) -> Div {
    div().p_3().text_sm().text_color(cx.theme().muted_foreground).child(text)
}

impl Focusable for Files {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for Files {
    const ZONE: Zone = Zone::Side;

    fn title(&self) -> SharedString {
        t(Msg::PanelFiles).into()
    }

    fn icon(&self) -> Option<Icon> {
        Some(Icon::empty().path("icons/files.svg"))
    }

    fn tip(&self, cx: &App) -> SharedString {
        with_keys(t(Msg::PanelFiles), &ShowFiles, cx)
    }

    fn closable(&self) -> bool {
        false
    }
}

impl Panel for Outline {
    const ZONE: Zone = Zone::Side;

    fn title(&self) -> SharedString {
        t(Msg::PanelOutline).into()
    }

    fn folded(&self) -> Option<bool> {
        // Takes no space when there are no headings
        Some(self.folded || self.headings.is_empty())
    }

    fn toggle_fold(&mut self, cx: &mut Context<Self>) {
        if self.headings.is_empty() {
            return;
        }
        self.fold(!self.folded, cx);
        cx.emit(Folded);
    }

    fn closable(&self) -> bool {
        false
    }
}

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = v_flex().size_full().track_focus(&self.focus);
        if self.root.is_none() {
            return base.child(hint(t(Msg::FilesEmpty), cx));
        }
        let base = base.on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" && this.editing.take().is_some() {
                this.rebuild(cx);
            }
        }));
        // References are pinned at the bottom, as tall as their rows, up to half the space
        let below = div().flex_none().h(ROW * self.rows_below() as f32).max_h(relative(0.5)).overflow_hidden();
        base.child(div().flex_1().min_h_0().child(self.rows(&self.tree, cx)))
            .child(div().flex_none().h_px().bg(cx.theme().border))
            .child(below.child(self.rows(&self.below, cx)))
    }
}

impl Files {
    /// One of the sections.
    fn rows(&self, state: &Entity<TreeState>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let menu_owner = this.clone();
        let editing = self.editing.as_ref().and_then(|edit| Some((edit.id.clone()?, edit.input.clone(), edit.is_dir)));
        let references: HashSet<_> =
            self.rows.iter().filter(|(_, row)| row.reference).map(|(id, _)| id.clone()).collect();
        tree(state, move |ix, entry, _, _, cx| {
            let item = entry.item().clone();
            // A folder dropped on the references section becomes a reference; dropped anywhere else, it switches the
            // project
            let droppable = |row: ListItem| {
                let this = this.clone();
                let over = cx.theme().drop_target;
                row.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(over)).on_drop(
                    move |paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        let paths = paths.paths().to_vec();
                        let _ = this.update(cx, |_, cx| cx.emit(FilesEvent::AddReferences(paths)));
                    },
                )
            };
            if let Some(section) = section(&item.id) {
                let icon = if entry.is_expanded() { IconName::ChevronDown } else { IconName::ChevronRight };
                let name = div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD);
                let title = h_flex().gap_1p5().child(Icon::new(icon).xsmall()).child(name.child(match section {
                    Section::References => t(Msg::PanelReferences).into(),
                    _ => item.label.clone(),
                }));
                let title = title.child(Self::buttons(&this, section));
                let row = ListItem::new(ix).h(ROW).py_0p5().pl_2().pr_1().text_sm().child(title);
                return if section == Section::References { droppable(row) } else { row };
            }
            // The title level doesn't count for rows inside the two sections
            let indent = px(16. + 14. * (entry.depth() - 1) as f32);
            let icon = match (entry.is_folder(), entry.is_expanded()) {
                (true, true) => IconName::FolderOpen,
                (true, false) => IconName::Folder,
                _ => IconName::File,
            };
            let this = this.clone();
            if let Some((_, input, is_dir)) = editing.as_ref().filter(|(id, ..)| *id == item.id) {
                let icon = Icon::new(if *is_dir { IconName::Folder } else { IconName::File }).small();
                let name = div().flex_1().min_w_0().child(Input::new(input).xsmall());
                let row = ListItem::new(ix).h(ROW).py_0p5().pl(indent).pr_1();
                return row.child(h_flex().gap_1p5().child(icon).child(name));
            }
            let row = ListItem::new(ix).h(ROW).py_0p5().pl(indent).text_sm().child(
                h_flex().gap_1p5().child(Icon::new(icon).small()).child(div().truncate().child(item.label.clone())),
            );
            let row = if references.contains(&item.id) { droppable(row) } else { row };
            row.when(!entry.is_folder(), |row| {
                row.on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.open(&item.id, cx));
                })
            })
        })
        .context_menu(move |_, entry, menu, _, cx| {
            let Some(files) = menu_owner.upgrade() else { return menu };
            files.read(cx).commands(&entry.item().id).into_iter().fold(menu, |menu, (msg, event)| {
                let files = menu_owner.clone();
                menu.item(PopupMenuItem::new(t(msg)).on_click(move |_, _, cx| {
                    let _ = files.update(cx, |_, cx| cx.emit(event()));
                }))
            })
        })
    }
}

/// The outline.
pub struct Outline {
    focus: FocusHandle,
    headings: Vec<Heading>,
    folded: bool,
}

/// The outline was folded or unfolded.
pub struct Folded;

impl EventEmitter<Folded> for Outline {}

/// The user clicked a heading and wants to jump to this line.
pub struct GoToLine(pub usize);

impl EventEmitter<GoToLine> for Outline {}

impl Outline {
    /// An empty outline.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Outline { focus: cx.focus_handle(), headings: vec![], folded: false }
    }

    /// Whether it is folded.
    pub fn is_folded(&self) -> bool {
        self.folded
    }

    /// Folds or unfolds it.
    pub fn fold(&mut self, folded: bool, cx: &mut Context<Self>) {
        self.folded = folded;
        cx.notify();
    }

    /// The current headings.
    pub fn headings(&self) -> &[Heading] {
        &self.headings
    }

    /// Replaces the headings.
    pub fn set(&mut self, headings: Vec<Heading>, cx: &mut Context<Self>) {
        if self.headings != headings {
            if self.headings.is_empty() != headings.is_empty() {
                cx.emit(Folded);
            }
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
        let top = self.headings.iter().map(|h| h.level).min().unwrap_or_default();
        base.child(
            uniform_list(
                "outline",
                self.headings.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|ix| {
                            let Heading { level, title, line, number } = this.headings[ix].clone();
                            let number = (!number.is_empty())
                                .then(|| div().flex_none().text_color(cx.theme().muted_foreground).child(number));
                            ListItem::new(ix)
                                .py_0p5()
                                .pl(px(8. + 12. * f32::from(level - top)))
                                .text_sm()
                                .child(h_flex().gap_1p5().children(number).child(div().truncate().child(title)))
                                .on_click(cx.listener(move |_, _, _, cx| cx.emit(GoToLine(line))))
                        })
                        .collect()
                }),
            )
            .size_full(),
        )
    }
}
