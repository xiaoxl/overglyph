//! 一个窗口：菜单栏、侧栏、标签区、状态栏，以及打开、保存、关闭的流程。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::Rope;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::command::CommandState;
use gpui_kit::component::input::{Position, RopeExt as _};
use gpui_kit::component::menu::{AppMenuBar, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, TitleBar, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use host::process::Cancel;
use i18n::{Lang, Msg, fill, t};
use overglyph_core::file::{self, Change, Encoding, LoadError, Loaded};
use overglyph_core::project::{self, Engine, Kind, Project, Section};
use overglyph_core::settings::{Interface, Key, Look, Settings};
use overglyph_core::{comment, complete, folder, outline};
use overglyph_tex::log::Level;
use overglyph_tex::quicktex::Evidence;
use overglyph_tex::synctex::SyncTex;
use overglyph_tex::target;

use crate::actions::*;
use crate::complete::Library;
use crate::console::Console;
use crate::dock::{Beside, Changed, Dock, Edge, NodeId, PanelId, Zone};
use crate::editor::{Source, Tab, TabEvent};
use crate::find::{Find, FindEvent};
use crate::git::{DiffView, GitPanel};
use crate::markdown::{MarkdownEvent, MarkdownView};
use crate::plots::{PlotsEvent, PlotsView};
use crate::preview::{PdfEvent, PdfView, Writing};
use crate::problems::{Problems, ProblemsEvent};
use crate::session::Session;
use crate::sidebar::{Files, FilesEvent, Folded, GoToLine, Outline, display_name};
use crate::watch::Watch;
use crate::web::{WebEvent, WebPanel};

/// 菜单里最多列出几个主文件，别的可以在文件树里指定。
const MAX_MAINS: usize = 12;

/// 停止输入多久后更新大纲。
const OUTLINE_DELAY: Duration = Duration::from_millis(200);

mod aside;
mod build;
mod console;
mod environment;
mod files;
mod follow;

mod git;
mod live;
mod numbers;
mod out;
mod pictures;
mod settings;
pub mod tools;
mod wait;

/// 编译到了哪一步。
#[derive(Clone, Copy, PartialEq)]
enum BuildState {
    Idle,
    Running,
    Done,
    Failed,
}

/// 编译这边正在做什么。一次只做一件，保存和打字都只是说“又变了”。
#[derive(Clone, Copy, PartialEq)]
enum Work {
    Idle,
    /// 编译存了盘的。
    Build,
    /// 排没存盘的 LaTeX。`fresh`：正在排的就是现在的样子。
    Live {
        fresh: bool,
    },
}

/// 上次编译用了多久。
struct Spent {
    time: Duration,
    /// 编译的是存了盘的。
    saved: bool,
    /// 没有排出新的 PDF。有错误也常常排得出来。
    old: bool,
    /// 为什么完整地编译。
    why: Option<overglyph_tex::quicktex::Why>,
    /// 机器忙，比平时慢得多。
    slow: Option<wait::Slow>,
    /// 没有运行 Quarto 文档里的代码。
    reused: bool,
}

/// 怎么保存。
#[derive(Clone, Copy, PartialEq)]
enum Saving {
    /// 用户要求的，有问题就问。
    Asked,
    /// 存到别处。
    As,
    /// 自动的，不打扰用户；要问才能存的就先不存。
    Auto,
}

/// 要记住的东西：打开着什么。
struct Memory {
    files: Vec<PathBuf>,
    folder: Option<PathBuf>,
    project: Option<Project>,
}

/// 一个窗口。
pub struct Workspace {
    focus: FocusHandle,
    dock: Entity<Dock>,
    menu_bar: Entity<AppMenuBar>,
    files: Entity<Files>,
    /// 用户指定的项目类型。
    kind: Option<Kind>,
    /// 检测到的项目类型。
    detected: Kind,
    engine: Option<Engine>,
    /// 用户指定的 LaTeX 主文件。
    entry: Option<PathBuf>,
    /// 项目里可以当主文件的。
    mains: Vec<PathBuf>,
    /// 上次编译的主文件。
    main: Option<PathBuf>,
    problems: Entity<Problems>,
    /// 终端，最近用过的在后。
    consoles: Vec<Entity<Console>>,
    /// 正在打开的控制台，和打开以后要运行的代码。
    opening: Vec<(overglyph_terminal::program::Kind, Vec<String>)>,
    /// 项目用的 Python 和 R，和能在终端里用的程序。
    found: environment::Found,
    finding: Task<()>,
    /// 正在装 Jupyter 的终端。
    installing: Option<EntityId>,
    /// 打开着的 PDF。
    pdfs: Vec<Entity<PdfView>>,
    markdown: Option<Entity<MarkdownView>>,
    plots: Option<Entity<PlotsView>>,
    web: Option<Entity<WebPanel>>,
    /// Quarto 的实时预览。
    live: Option<live::Live>,
    /// 用户渲染过的 Quarto 文件或网页，保存后自动更新它。
    rendered: Option<PathBuf>,
    /// 哪些 `.qmd` 做成了 PDF，和 PDF 在哪里。PDF 开着时，保存后更新它。
    rendered_pdfs: HashMap<PathBuf, PathBuf>,
    /// 哪些文件渲染成了网页，和网页在哪里。
    made_pages: HashMap<PathBuf, PathBuf>,
    /// 打开以后找过渲染结果的标签；每次打开只主动显示一次。
    looked: HashSet<EntityId>,
    /// 每个文件上次看的是哪一种预览。
    watched: HashMap<EntityId, PanelId>,
    /// 刚才显示着哪些预览。
    previewed: Vec<PanelId>,
    /// 上次让预览对齐到哪个标签的哪一行；`None` 表示接下来的滚动是预览引起的。
    scrolled: Option<(EntityId, Option<usize>)>,
    /// 上次在预览里标出了哪个标签的哪一段。
    selected_source: Option<(EntityId, std::ops::Range<usize>)>,
    build: BuildState,
    /// 取消最近一次编译。
    cancel: Cancel,
    build_task: Task<()>,
    /// 正在编译时又存了，编译完再来一次。
    build_again: bool,
    /// 忙的时候又写了，再排一次没存盘的。
    write_again: bool,
    /// 在做什么，和这是第几件。
    work: Work,
    turn: usize,
    /// 上次编译用了多久。
    spent: Option<Spent>,
    /// 写到一半、所以没有更新 PDF 的地方。
    held: Option<overglyph_tex::quicktex::Held>,
    /// 为什么没有边写边编译。
    blocked: Option<build::Blocked>,
    /// 替用户先编译过一次的主文件。
    begun: HashSet<PathBuf>,
    /// 只能存盘以后更新 PDF 的 Quarto 文档。
    saved_only: HashSet<PathBuf>,
    /// 用户在等结果，编译的优先级高一点。
    hurry: Option<host::urgency::Hurry>,
    /// 现在这件事做了多久、机器忙不忙。
    wait: wait::Wait,
    /// 每个主文件平时更新一次要多久。
    usual: HashMap<PathBuf, Duration>,
    /// 等打字停下来。
    pause: Task<()>,
    /// 上次编译的 LaTeX 文档，里面有等着下一次的引擎。
    latex: Option<overglyph_tex::quicktex::Session>,
    /// 排 Quarto 生成的 LaTeX；渲染时拿走，完了放回来。
    typesetter: Option<overglyph_quarto::engine::Typesetter>,
    /// 刚按下右花括号，等它写进去。
    closing_brace: bool,
    /// 说过没有信任所以不自动编译了。
    trust_explained: bool,
    /// 问题面板是我们打开的，改好了就收起来。
    opened_problems: bool,
    /// 上次渲染哪个文件用了多久，决定保存时要不要再运行它的代码。
    render_time: Option<(PathBuf, Duration)>,
    /// 上次按哪个标签的哪些行去 PDF 里找过。
    synced: Option<(EntityId, std::ops::RangeInclusive<usize>)>,
    /// 正文里上次选中的行，用来知道选择有没有变。
    chosen: Option<(EntityId, std::ops::RangeInclusive<usize>)>,
    outline: Entity<Outline>,
    find: Entity<Find>,
    git: Entity<GitPanel>,
    /// 停止正在运行的 Git 命令。
    git_cancel: Cancel,
    /// 正在看有什么变化；看完还要不要再看一次。
    git_looking: bool,
    git_look_again: bool,
    diff: Option<Entity<DiffView>>,
    diff_task: Task<()>,
    /// 补全用的标签、文献和文件。
    library: Rc<RefCell<Library>>,
    indexing: Task<()>,
    watch: Option<Watch>,
    watching: Task<()>,
    tabs: Vec<Entity<Tab>>,
    active: Option<Entity<Tab>>,
    /// 每个标签上次在哪一组，用来发现用户把它拖到了别处。
    groups: HashMap<EntityId, NodeId>,
    /// “在旁边打开”用的标签：再打开别的就换掉它。
    side: Option<Entity<Tab>>,
    untitled: usize,
    /// 编译前正在保存所有文件，不要每存一个就编译一次。
    saving_all: bool,
    /// 用户刚点了关闭的标签，可能一次关好几个，一起问。
    asked_to_close: Vec<Entity<Tab>>,
    /// 正在问要不要保存，不要再问一遍。
    closing: bool,
    outline_task: Option<Task<()>>,
    /// 上次拆出来、现在还没有全部恢复的窗口。
    outs: Vec<out::Waiting>,
    /// 哪个主文件，和它编译出来的编号；没有编译过就是 `None`。
    evidence: Option<(PathBuf, Option<Evidence>)>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    /// 建一个空窗口的内容。
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let files = cx.new(Files::new);
        let outline = cx.new(Outline::new);
        let problems = cx.new(Problems::new);
        let find = cx.new(|cx| Find::new(window, cx));
        let git = cx.new(|cx| GitPanel::new(window, cx));
        let side = [vec![(&files).into(), (&find).into(), (&git).into()], vec![(&outline).into()]];
        let dock = cx.new(|cx| Dock::new(side, vec![(&problems).into()], window, cx).expect("开头的摆放是固定的"));
        let subscriptions = vec![
            cx.subscribe_in(&files, window, Self::on_files),
            cx.subscribe_in(&outline, window, |this, _, _: &Folded, window, cx| {
                this.dock.update(cx, |dock, cx| dock.folds_changed(cx));
                this.remember(window, cx);
            }),
            cx.subscribe_in(&find, window, Self::on_find),
            cx.subscribe_in(&git, window, Self::on_git),
            cx.subscribe_in(&problems, window, |this, _, ProblemsEvent::Open(path, line), window, cx| {
                this.go_to(path.clone(), line.map(|line| line - 1), window, cx);
            }),
            cx.subscribe_in(&outline, window, |this, _, GoToLine(line), window, cx| {
                if let Some(tab) = this.active.clone() {
                    this.put_cursor(&tab, *line, window, cx);
                    this.raise(&tab, cx);
                }
            }),
            cx.subscribe_in(&dock, window, |this, _, _: &Changed, window, cx| {
                this.follow_moved_tab(window, cx);
                this.remember_preview(cx);
                this.restore_outs(window, cx);
            }),
            cx.observe_keystrokes(|this, event, window, cx| {
                let key = &event.keystroke;
                this.closing_brace = key.key_char.as_deref() == Some("}")
                    || key.key == "}"
                    || (key.key == "]" && key.modifiers.shift && !key.modifiers.control);
                if this.closing_brace {
                    // 字可能已经写进去了，也可能还没有；没有的话，编辑器有变化时再看
                    cx.defer_in(window, |this, window, cx| this.close_environment(window, cx));
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.window_switched(window.is_window_active(), window, cx);
            }),
            cx.observe_window_appearance(window, |_, _, cx| {
                if cx.global::<Session>().settings().theme == Look::Auto {
                    cx.defer(crate::settings::apply_look);
                }
            }),
        ];
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.should_close(window, cx)).unwrap_or(true)
        });
        out::frame_windows(&dock, window, cx);
        console::put_button(&dock, cx);
        let this = (window.window_handle(), cx.weak_entity());
        cx.global_mut::<Session>().windows.push(this);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Workspace {
            focus,
            dock,
            menu_bar: AppMenuBar::new(cx),
            files,
            kind: None,
            detected: Kind::Folder,
            engine: None,
            entry: None,
            mains: vec![],
            main: None,
            problems,
            consoles: vec![],
            opening: vec![],
            found: environment::Found::default(),
            finding: Task::ready(()),
            installing: None,
            pdfs: vec![],
            markdown: None,
            plots: None,
            web: None,
            live: None,
            rendered: None,
            rendered_pdfs: HashMap::new(),
            made_pages: HashMap::new(),
            looked: HashSet::new(),
            watched: HashMap::new(),
            previewed: vec![],
            scrolled: None,
            selected_source: None,
            build: BuildState::Idle,
            cancel: Cancel::default(),
            build_task: Task::ready(()),
            build_again: false,
            write_again: false,
            work: Work::Idle,
            turn: 0,
            spent: None,
            held: None,
            blocked: None,
            begun: HashSet::new(),
            saved_only: HashSet::new(),
            hurry: None,
            wait: wait::Wait::default(),
            usual: HashMap::new(),
            pause: Task::ready(()),
            latex: None,
            typesetter: None,
            closing_brace: false,
            trust_explained: false,
            opened_problems: false,
            render_time: None,
            synced: None,
            chosen: None,
            outline,
            find,
            git,
            git_cancel: Cancel::default(),
            git_looking: false,
            git_look_again: false,
            diff: None,
            diff_task: Task::ready(()),
            library: Rc::default(),
            indexing: Task::ready(()),
            watch: None,
            watching: Task::ready(()),
            tabs: vec![],
            active: None,
            groups: HashMap::new(),
            side: None,
            untitled: 0,
            saving_all: false,
            asked_to_close: vec![],
            closing: false,
            outline_task: None,
            outs: vec![],
            evidence: None,
            _subscriptions: subscriptions,
        };
        if cx.global::<Session>().watch {
            this.start_watching(window, cx);
        }
        this.find_programs(window, cx);
        this
    }

    /// 打开着的标签。
    pub fn tabs(&self) -> &[Entity<Tab>] {
        &self.tabs
    }

    /// 当前标签。
    pub fn active(&self) -> Option<&Entity<Tab>> {
        self.active.as_ref()
    }

    /// 大纲面板。
    pub fn outline(&self) -> &Entity<Outline> {
        &self.outline
    }

    /// 文件树面板。
    pub fn files(&self) -> &Entity<Files> {
        &self.files
    }

    /// 当前项目的文件夹。
    pub fn root<'a>(&self, cx: &'a App) -> Option<&'a Path> {
        self.files.read(cx).root()
    }

    /// 当前项目的类型：用户指定的，或者检测到的。
    pub fn kind(&self) -> Kind {
        self.kind.unwrap_or(self.detected)
    }

    /// 标签区。
    pub fn dock(&self) -> &Entity<Dock> {
        &self.dock
    }

    /// 重新读菜单内容。
    pub fn reload_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
        cx.notify();
    }

    /// 显示一条提示。
    pub fn notify_user(&self, kind: NotificationType, text: String, window: &mut Window, cx: &mut App) {
        window.push_notification(Notification::new().message(text).with_type(kind), cx);
    }

    // ---- 打开 ----

    /// 新建一个空文件。
    pub fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.untitled += 1;
        self.add_tab(Source::New(self.untitled), None, window, cx);
    }

    /// 恢复一份上次没保存的内容。
    pub fn restore(&mut self, draft: overglyph_core::recovery::Draft, window: &mut Window, cx: &mut Context<Self>) {
        if draft.path.is_none() {
            self.untitled += 1;
        }
        self.add_tab(Source::Draft(draft, self.untitled), None, window, cx);
    }

    /// 打开一个项目，代替现在的。返回有没有打开；用户不想关掉没保存的文件时不打开。
    pub fn open_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let old = self.root(cx).map(Path::to_owned);
        if old.as_ref() == Some(&path) {
            return Task::ready(true);
        }
        let before = self.memory(cx);
        // 还没有项目时打开的文件留着
        let tabs = if old.is_some() { self.tabs.clone() } else { vec![] };
        let closed = if tabs.is_empty() { Task::ready(true) } else { self.close(tabs, window, cx) };
        cx.spawn_in(window, async move |this, cx| {
            if !closed.await {
                return false;
            }
            let files = this.update_in(cx, |this, window, cx| {
                // 关标签时会记成一个都没打开
                this.store(before, window, cx);
                this.enter(path, window, cx)
            });
            let Ok(files) = files else { return false };
            let files =
                cx.background_spawn(async move { files.into_iter().filter(|p| p.is_file()).collect::<Vec<_>>() }).await;
            let Ok(opened) = this.update_in(cx, |this, window, cx| this.open(files, false, window, cx)) else {
                return false;
            };
            opened.await;
            // 不等用户回答，后面的文件先打开
            let _ = this.update_in(cx, |this, window, cx| {
                this.files_restored(window, cx);
                this.welcome_folder(window, cx);
            });
            true
        })
    }

    /// 换成这个项目，返回它上次打开着的文件。
    fn enter(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Vec<PathBuf> {
        let project = cx.global::<Session>().project(&path).cloned().unwrap_or_else(|| Project::new(path.clone()));
        self.kind = project.kind;
        self.detected = Kind::Folder;
        self.engine = project.engine;
        self.main = project.main.clone();
        self.entry = project.entry.clone();
        self.mains = vec![];
        self.cancel.cancel();
        (self.build_again, self.write_again) = (false, false);
        self.build = BuildState::Idle;
        (self.spent, self.held, self.blocked) = (None, None, None);
        self.trust_explained = false;
        self.evidence = None;
        self.library.borrow_mut().numbers = std::sync::Arc::default();
        self.problems.update(cx, |problems, cx| problems.set(vec![], None, cx));
        self.rendered = None;
        self.rendered_pdfs.clear();
        self.made_pages.clear();
        self.stop_live(cx);
        self.find.update(cx, |find, cx| find.clear(cx));
        for pdf in std::mem::take(&mut self.pdfs) {
            self.dock.update(cx, |dock, cx| dock.remove(pdf.entity_id(), cx));
        }
        self.files.update(cx, |files, cx| files.enter(path.clone(), project.references.clone(), &project.folded, cx));
        self.outline.update(cx, |outline, cx| outline.fold(project.folded.contains(&Section::Outline), cx));
        self.dock.update(cx, |dock, cx| dock.folds_changed(cx));
        for tab in self.tabs.clone() {
            self.classify(&tab, cx);
        }
        if let Some(diff) = self.diff.take() {
            self.dock.update(cx, |dock, cx| dock.remove(diff.entity_id(), cx));
        }
        self.outs = project.outs.iter().cloned().map(out::Waiting::new).collect();
        self.detect(cx);
        self.update_library(cx);
        self.refresh_git(cx);
        self.find_programs(window, cx);
        let files = project.files.clone();
        let result = cx.global_mut::<Session>().remember_project(project, true);
        self.report_state(result, window, cx);
        self.refresh_menus(cx);
        files
    }

    /// 打开一些文件或文件夹。已经打开的文件只切过去；第一个文件夹是项目，其余的是参考。
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.open(paths, false, window, cx).detach();
    }

    /// `beside`：在旁边打开，当前标签不变。
    fn open(&mut self, paths: Vec<PathBuf>, beside: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let mut project = false;
            for path in paths {
                let work = cx.background_spawn(async move {
                    let path = std::path::absolute(&path).unwrap_or(path);
                    let loaded = (!path.is_dir() && !is_pdf(&path)).then(|| file::load(&path));
                    (path, loaded)
                });
                let (path, loaded) = work.await;
                let step = this.update_in(cx, |this, window, cx| match loaded {
                    Some(loaded) => {
                        this.opened(path, loaded, beside, window, cx);
                        Task::ready(true)
                    }
                    None if is_pdf(&path) => {
                        this.show_pdf(path, false, None, window, cx);
                        Task::ready(true)
                    }
                    None if project => {
                        this.add_references(vec![path], window, cx);
                        Task::ready(true)
                    }
                    None => {
                        project = true;
                        this.open_folder(path, window, cx)
                    }
                });
                let Ok(step) = step else { return };
                if !step.await {
                    return;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| this.remember(window, cx));
        })
    }

    fn opened(
        &mut self,
        path: PathBuf,
        result: Result<Loaded, LoadError>,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.find(&path, cx) {
            if beside {
                self.show_beside(&tab, window, cx);
            } else {
                self.show(&tab, window, cx);
            }
            return self.raise(&tab, cx);
        }
        // 参考文件只读，别的窗口里打开着也没关系
        if !self.is_reference(&path, cx) && focus_in_other_window(&path, window, cx) {
            return;
        }
        let name = display_name(&path);
        match result {
            Ok(loaded) => {
                if loaded.mixed_newlines {
                    let text = fill(t(Msg::NoticeMixedNewlines), &[("name", &name)]);
                    self.notify_user(NotificationType::Info, text, window, cx);
                }
                let source = Source::File(path, loaded);
                if beside {
                    self.open_beside(source, window, cx);
                } else {
                    self.add_tab(source, None, window, cx);
                }
            }
            Err(e) => {
                let error = match e {
                    LoadError::TooLarge => t(Msg::NoticeTooLarge).to_owned(),
                    LoadError::NotText => t(Msg::NoticeNotText).to_owned(),
                    LoadError::Io(e) => e.to_string(),
                };
                let text = fill(t(Msg::NoticeOpenFailed), &[("name", &name), ("error", &error)]);
                self.notify_user(NotificationType::Error, text, window, cx);
            }
        }
    }

    /// 这个文件所在的标签。
    pub fn find(&self, path: &Path, cx: &App) -> Option<Entity<Tab>> {
        let same = |other: &Path| {
            other == path || matches!((other.canonicalize(), path.canonicalize()), (Ok(a), Ok(b)) if a == b)
        };
        self.tabs.iter().find(|tab| tab.read(cx).path.as_deref().is_some_and(same)).cloned()
    }

    /// 打开文件并跳到一行（从 0 开始）。
    pub fn go_to(&mut self, path: PathBuf, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_part(path, line, 0..0, window, cx);
    }

    /// 打开文件，选中一行（从 0 开始）里的一段字节。
    fn go_to_part(
        &mut self,
        path: PathBuf,
        line: Option<usize>,
        part: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = match self.find(&path, cx) {
            Some(tab) => {
                self.show(&tab, window, cx);
                self.raise(&tab, cx);
                Task::ready(())
            }
            None => self.open(vec![path.clone()], false, window, cx),
        };
        cx.spawn_in(window, async move |this, cx| {
            opened.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let (Some(tab), Some(line)) = (this.find(&path, cx), line) {
                    this.put_cursor(&tab, line, window, cx);
                    let editor = tab.read(cx).editor.clone();
                    editor.update(cx, |e, cx| {
                        let (start, len) = (e.cursor(), e.text().len());
                        // 搜索以后可能又改过
                        let part = (start + part.start).min(len)..(start + part.end).min(len);
                        if !part.is_empty()
                            && e.text().is_char_boundary(part.start)
                            && e.text().is_char_boundary(part.end)
                        {
                            e.set_selected_range(part, cx);
                        }
                    });
                }
            });
        })
        .detach();
    }

    /// 打开命令面板；已经开着对话框就不管。
    pub fn show_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<CommandState>> {
        (!window.has_active_dialog(cx)).then(|| crate::palette::open(window, cx).1)
    }

    /// 切到一个标签。
    pub fn show(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |dock, cx| dock.focus(tab.entity_id(), window, cx));
        self.activate(tab.clone(), window, cx);
    }

    /// 建一个标签，放在 `after` 后面；没有给就放在当前标签后面。
    fn add_tab(
        &mut self,
        source: Source,
        after: Option<&Entity<Tab>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Tab> {
        let library = self.library.clone();
        let tab = cx.new(|cx| Tab::new(source, library, window, cx));
        self.classify(&tab, cx);
        self._subscriptions.push(cx.subscribe_in(&tab, window, |this, tab, event, window, cx| match event {
            TabEvent::Focused => this.activate(tab.clone(), window, cx),
            // 别的组里露出一个标签（例如拆分以后），不影响当前标签
            TabEvent::Shown => {
                let group = |tab: &Entity<Tab>| this.node_of(tab, cx);
                if this.active.as_ref().and_then(group).is_none_or(|node| group(tab) == Some(node)) {
                    this.activate(tab.clone(), window, cx);
                }
            }
            TabEvent::Changed => {
                crate::pace::typed(window, cx);
                if this.active.as_ref() == Some(tab) {
                    this.update_outline(OUTLINE_DELAY, cx);
                    this.update_markdown(window, cx);
                }
                cx.notify();
            }
            TabEvent::Typed => {
                host::urgency::typed();
                // 停下来会重新看
                this.held = None;
                if this.active.as_ref() == Some(tab) {
                    this.build_after_pause(window, cx);
                }
                for pdf in &this.pdfs {
                    pdf.update(cx, |pdf, _| pdf.typed());
                }
            }
            TabEvent::Close => {
                if this.asked_to_close.is_empty() {
                    cx.defer_in(window, |this, window, cx| {
                        let tabs = std::mem::take(&mut this.asked_to_close);
                        this.close(tabs, window, cx).detach();
                    });
                }
                this.asked_to_close.push(tab.clone());
            }
            TabEvent::Pictures(pictures) => this.paste_pictures(tab, pictures.clone(), window, cx),
            TabEvent::AutoSave => this.auto_save(tab, window, cx),
            TabEvent::AllowEdit => this.allow_edit(tab, window, cx),
        }));
        // 状态栏的行列；光标闪烁也会触发，但那时窗口本来就要重画
        let editor = tab.read(cx).editor.clone();
        self._subscriptions.push(cx.observe_in(&editor, window, {
            let tab = tab.downgrade();
            move |this, _, window, cx| {
                if let Some(tab) = tab.upgrade().filter(|tab| this.active.as_ref() == Some(tab)) {
                    this.close_environment(window, cx);
                    if this.held.is_some() {
                        this.show_held(cx);
                    }
                    // 在正文里另选了一处，预览那边标过来的就过时了
                    let selected = tab.read(cx).selected_lines(cx).map(|lines| (tab.entity_id(), lines));
                    if this.chosen != selected {
                        if selected.is_some() && !tab.read(cx).marks().is_empty() {
                            tab.update(cx, |tab, cx| tab.mark(vec![], window, cx)); // 只清掉，不滚动
                        }
                        this.chosen = selected;
                    }
                    this.sync_selection(&tab, cx);
                    this.sync_markdown(&tab, cx);
                    this.sync_live(&tab, cx);
                }
                cx.notify();
            }
        }));

        let after = after.or(self.active.as_ref()).map(|tab| tab.entity_id());
        self.tabs.push(tab.clone());
        self.mark_faults(std::slice::from_ref(&tab), cx);
        self.mark_changes(cx);
        self.dock.update(cx, |dock, cx| dock.add(&tab, after, cx));
        self.show(&tab, window, cx);
        tab
    }

    // ---- 在旁边打开 ----

    fn node_of(&self, tab: &Entity<Tab>, cx: &App) -> Option<NodeId> {
        self.dock.read(cx).group_of(tab.entity_id(), cx).map(|group| group.node)
    }

    /// 旁边那个标签；它已经关掉，或者和正在编辑的合到一组时没有。
    fn side(&self, cx: &App) -> Option<Entity<Tab>> {
        let side = self.side.as_ref().filter(|side| self.tabs.contains(side))?;
        let apart = self.active.as_ref().is_none_or(|a| a == side || self.node_of(a, cx) != self.node_of(side, cx));
        apart.then(|| side.clone())
    }

    fn open_beside(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let (writing, old) = (self.active.clone(), self.side(cx));
        let tab = self.add_tab(source, old.as_ref(), window, cx);
        if let Some(writing) = writing {
            self.place_beside(&tab, old, &writing, window, cx);
        }
    }

    /// 已经打开的标签改到旁边显示；本来就在另一组的，留在原处。
    fn show_beside(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(writing) = self.active.clone() else { return self.show(tab, window, cx) };
        if *tab == writing {
            // 这一组只有它自己时，已经没有别的可以并排看
            if self.dock.read(cx).group_of(tab.entity_id(), cx).is_some_and(|group| group.panels.len() > 1) {
                self.split(Beside::Right, window, cx);
            }
        } else if self.node_of(tab, cx) != self.node_of(&writing, cx) {
            self.dock.update(cx, |dock, cx| dock.select(tab.entity_id(), cx));
        } else {
            let old = self.side(cx);
            self.place_beside(tab, old, &writing, window, cx);
        }
    }

    /// 把标签放到旁边，换掉那里原来的（改过的留着），再回到正在写的标签。
    fn place_beside(
        &mut self,
        tab: &Entity<Tab>,
        old: Option<Entity<Tab>>,
        writing: &Entity<Tab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = old.filter(|old| old != tab);
        let id = tab.entity_id();
        // 右边已经有预览，再分一栏就太窄了
        let below = self.dock.read(cx).group_in(Zone::Preview, cx).is_some();
        let beside = if below { Beside::Below } else { Beside::Right };
        match &old {
            Some(old) if self.node_of(old, cx) == self.node_of(tab, cx) => {}
            Some(old) => self.dock.update(cx, |dock, cx| dock.move_after(id, old.entity_id(), cx)),
            None => self.dock.update(cx, |dock, cx| dock.split(id, beside, cx)),
        }
        self.side = Some(tab.clone());
        let old = old.filter(|old| !old.read(cx).dirty() && !old.read(cx).allowed);
        // 正在看的就是旁边那个：焦点跟到新的标签
        let stay = old.as_ref() != Some(writing) && self.node_of(tab, cx) != self.node_of(writing, cx);
        self.show(if stay { writing } else { tab }, window, cx);
        if let Some(old) = old {
            self.remove(&[old], window, cx);
        }
    }

    // ---- 项目和参考 ----

    fn on_files(&mut self, from: &Entity<Files>, event: &FilesEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FilesEvent::AskCreate(dir, is_dir) => {
                from.update(cx, |files, cx| files.edit_new(dir.clone(), *is_dir, window, cx));
            }
            FilesEvent::AskRename(path) => from.update(cx, |files, cx| files.edit_name(path.clone(), window, cx)),
            FilesEvent::Create(path, is_dir) => self.create_entry(path.clone(), *is_dir, window, cx),
            FilesEvent::Rename(old, new) => self.rename_entry(old.clone(), new.clone(), window, cx),
            FilesEvent::BadName(name) => {
                let text = fill(t(Msg::NoticeBadName), &[("name", name)]);
                self.notify_user(NotificationType::Error, text, window, cx);
            }
            FilesEvent::Delete(path) => self.delete_entry(path.clone(), window, cx),
            FilesEvent::Reveal(path) => cx.reveal_path(path),
            FilesEvent::CopyPath(path) => cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string())),
            FilesEvent::Listed => self.update_watch(cx),
            FilesEvent::Open(path) => {
                // 旁边已经开着参考时，接着在那里看
                let beside = self.is_reference(path, cx) && self.side(cx).is_some();
                self.open(vec![path.clone()], beside, window, cx).detach();
            }
            FilesEvent::SetMain(path) => self.set_entry(Some(path.clone()), window, cx),
            FilesEvent::OpenBeside(path) => self.open(vec![path.clone()], true, window, cx).detach(),
            FilesEvent::CopyToProject(path) => self.copy_to_project(path.clone(), window, cx),
            FilesEvent::OpenAsProject(path) => {
                let path = path.clone();
                crate::open_window(cx, move |w, window, cx| w.open_paths(vec![path], window, cx));
            }
            FilesEvent::AskReference => self.ask_open(Ask::Reference, window, cx),
            FilesEvent::AddReferences(paths) => self.add_references(paths.clone(), window, cx),
            FilesEvent::RemoveReference(path) => {
                let kept = self.files.read(cx).references().iter().filter(|r| *r != path).cloned().collect();
                self.files.update(cx, |files, cx| files.set_references(kept, cx));
                self.remember(window, cx);
            }
            FilesEvent::Folded => self.remember(window, cx),
        }
    }

    pub(crate) fn show_files(&mut self, cx: &mut Context<Self>) {
        let files = self.files.entity_id();
        self.dock.update(cx, |dock, cx| dock.select(files, cx));
    }

    /// 把文件夹加进参考；混在里面的文件直接打开。
    pub fn add_references(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else {
            return self.notify_user(NotificationType::Info, t(Msg::NoticeNoProject).to_owned(), window, cx);
        };
        let mut roots = self.files.read(cx).references().to_vec();
        let mut files = vec![];
        for path in paths {
            let path = std::path::absolute(&path).unwrap_or(path);
            if !path.is_dir() {
                files.push(path);
            } else if project::contains(&root, &path) {
                let text = fill(t(Msg::NoticeAlreadyInProject), &[("name", &display_name(&path))]);
                self.notify_user(NotificationType::Info, text, window, cx);
            } else if !roots.contains(&path) {
                roots.push(path);
            }
        }
        self.files.update(cx, |files, cx| {
            files.set_references(roots, cx);
            files.fold(Section::References, false, cx);
        });
        self.show_files(cx);
        self.remember(window, cx);
        if !files.is_empty() {
            self.open_paths(files, window, cx);
        }
    }

    fn copy_to_project(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else { return };
        let name = display_name(&path);
        let work = cx.background_spawn(async move { folder::copy_into(&path, &root) });
        cx.spawn_in(window, async move |this, cx| {
            let copied = work.await;
            let _ = this.update_in(cx, |this, window, cx| match copied {
                Ok(path) => {
                    this.refresh_files(cx);
                    this.open_paths(vec![path], window, cx);
                }
                Err(e) => {
                    let text = fill(t(Msg::NoticeCopyFailed), &[("name", &name), ("error", &e)]);
                    this.notify_user(NotificationType::Error, text, window, cx);
                }
            });
        })
        .detach();
    }

    /// 有项目时，项目以外的文件都是参考。
    fn is_reference(&self, path: &Path, cx: &App) -> bool {
        let settings = cx.global::<Session>().settings_file();
        settings != Some(path) && self.root(cx).is_some_and(|root| !project::contains(root, path))
    }

    fn classify(&self, tab: &Entity<Tab>, cx: &mut Context<Self>) {
        let reference = tab.read(cx).path.as_deref().is_some_and(|path| self.is_reference(path, cx));
        tab.update(cx, |tab, cx| tab.set_reference(reference, cx));
    }

    fn allow_edit(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        // 别的窗口里已经能改，就到那里去改，免得两边互相覆盖
        if tab.read(cx).path.clone().is_some_and(|path| focus_in_other_window(&path, window, cx)) {
            return;
        }
        tab.update(cx, |tab, cx| {
            tab.allowed = true;
            cx.notify();
        });
        self.show(tab, window, cx);
    }

    fn refresh_files(&mut self, cx: &mut Context<Self>) {
        self.files.update(cx, |files, cx| files.refresh(cx));
        self.detect(cx);
        self.update_library(cx);
        self.refresh_git(cx);
    }

    /// 重新看看是什么项目。
    fn detect(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else { return };
        let work = cx.background_spawn({
            let root = root.clone();
            async move { (project::detect(&root), project::main_files(&root)) }
        });
        cx.spawn(async move |this, cx| {
            let (kind, mains) = work.await;
            let _ = this.update(cx, |this, cx| {
                // 等的时候可能已经换了项目
                if this.root(cx) == Some(&root) && (this.detected != kind || this.mains != mains) {
                    (this.detected, this.mains) = (kind, mains);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 指定项目类型；`None` 是自动检测。
    pub fn set_kind(&mut self, kind: Option<Kind>, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.remember(window, cx);
        cx.notify();
    }

    /// 指定 LaTeX 主文件；`None` 是看正在写哪个。
    pub fn set_entry(&mut self, entry: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.entry = entry;
        self.update_library(cx);
        self.remember(window, cx);
        cx.notify();
    }

    // ---- 编译 ----

    fn active_is_reference(&self, cx: &App) -> bool {
        self.active.as_ref().is_some_and(|tab| tab.read(cx).reference)
    }

    async fn save_all(this: &WeakEntity<Self>, cx: &mut AsyncWindowContext) -> bool {
        let tabs = this.update(cx, |this, cx| {
            this.saving_all = true;
            let unsaved = |tab: &&Entity<Tab>| tab.read(cx).dirty() && tab.read(cx).path.is_some();
            this.tabs.iter().filter(unsaved).cloned().collect::<Vec<_>>()
        });
        let mut all = true;
        for tab in tabs.unwrap_or_default() {
            all = match this.update_in(cx, |this, window, cx| this.save(tab, false, window, cx)) {
                Ok(saved) => saved.await,
                Err(_) => false,
            };
            if !all {
                break;
            }
        }
        this.update(cx, |this, _| this.saving_all = false).is_ok() && all
    }

    fn toggle_problems(&mut self, cx: &mut Context<Self>) {
        let id = self.problems.entity_id();
        self.dock.update(cx, |dock, cx| {
            if dock.is_shown(id, cx) {
                dock.set_open(Edge::Bottom, false, cx);
            } else {
                // 那里可能正显示着终端
                dock.set_open(Edge::Bottom, true, cx);
                dock.select(id, cx);
            }
        });
    }

    // ---- PDF ----

    /// 打开着的 PDF。
    pub fn pdfs(&self) -> &[Entity<PdfView>] {
        &self.pdfs
    }

    /// 问题面板。
    pub fn problems(&self) -> &Entity<Problems> {
        &self.problems
    }

    /// 显示 PDF；已经打开的重新读。放在正在写的文件旁边，不抢焦点。
    fn show_pdf(
        &mut self,
        path: PathBuf,
        outdated: bool,
        sync: Option<SyncTex>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.synced = None;
        if let Some(pdf) = self.pdfs.iter().find(|pdf| pdf.read(cx).path() == path) {
            let writing = self.writing_at(cx);
            return pdf.update(cx, |pdf, cx| pdf.reload(outdated, sync, writing, cx));
        }
        let pdf = cx.new(|cx| PdfView::new(path, sync, cx));
        self._subscriptions.push(cx.subscribe_in(&pdf, window, Self::on_pdf));
        self.pdfs.push(pdf.clone());
        self.place_aside(&pdf, window, cx);
    }

    /// 光标在正文的哪里。关掉了同步就不管。
    fn writing_at(&self, cx: &App) -> Option<Writing> {
        let tab = self.active.as_ref().filter(|_| cx.global::<Session>().settings().sync)?.read(cx);
        let editor = tab.editor.read(cx);
        let at = editor.cursor_position();
        let length = editor.text().slice_line(at.line as usize).len();
        let part = at.character as f32 / length.max(1) as f32;
        Some(Writing { path: tab.path.clone()?, line: at.line as usize + 1, part })
    }

    fn on_pdf(&mut self, pdf: &Entity<PdfView>, event: &PdfEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PdfEvent::Jump(path, line) => self.go_to(path.clone(), Some(line - 1), window, cx),
            PdfEvent::Selected(files) => {
                if cx.global::<Session>().settings().sync || files.is_empty() {
                    self.mark_sources(files, window, cx);
                }
            }
            PdfEvent::Closed => self.pdfs.retain(|p| p != pdf),
        }
    }

    /// 在打开着的源码里标出这些行（从 1 开始）。
    fn mark_sources(&mut self, files: &[(PathBuf, Vec<usize>)], window: &mut Window, cx: &mut Context<Self>) {
        let mut marks: HashMap<EntityId, Vec<usize>> = HashMap::new();
        for (path, lines) in files {
            if let Some(tab) = self.find(path, cx) {
                marks.entry(tab.entity_id()).or_default().extend(lines.iter().map(|line| line - 1));
            }
        }
        for tab in self.tabs.clone() {
            let mut lines = marks.remove(&tab.entity_id()).unwrap_or_default();
            lines.sort_unstable();
            self.in_window_of(&tab, window, cx, |window, cx| tab.update(cx, |tab, cx| tab.mark(lines, window, cx)));
        }
    }

    /// 选中正文时，在 PDF 上标出对应的行。每次光标闪烁也会来，所以没有变化就马上返回。
    fn sync_selection(&mut self, tab: &Entity<Tab>, cx: &mut Context<Self>) {
        if self.pdfs.is_empty() || !cx.global::<Session>().settings().sync {
            return;
        }
        let path = tab.read(cx).path.clone();
        let selected = tab.read(cx).selected_lines(cx).map(|lines| (tab.entity_id(), lines));
        if selected == self.synced {
            return;
        }
        for pdf in self.pdfs.clone() {
            let marks = match (&selected, &path, pdf.read(cx).sync()) {
                (Some((_, lines)), Some(path), Some(sync)) => sync.lines(path, lines.clone()),
                _ => vec![],
            };
            pdf.update(cx, |pdf, cx| pdf.mark(marks, true, cx));
        }
        self.synced = selected;
    }

    /// 在 PDF 里找到光标所在的行。
    fn show_in_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone() else { return };
        let line = tab.read(cx).editor.read(cx).cursor_position().line as usize + 1;
        let path = tab.read(cx).path.clone();
        // 网页预览和 PDF 可能同时开着
        let in_web = self.show_in_live(&tab, line, cx);
        for pdf in self.pdfs.clone() {
            let spot = pdf.read(cx).sync().and_then(|sync| sync.nearest(path.as_deref()?, line));
            if let Some(spot) = spot {
                let id = pdf.entity_id();
                // PDF 和正文在同一组时，切过去才看得到
                self.dock.update(cx, |dock, cx| dock.select(id, cx));
                return pdf.update(cx, |pdf, cx| pdf.mark(vec![spot], true, cx));
            }
        }
        if in_web {
            return;
        }
        self.notify_user(NotificationType::Info, t(Msg::NoticeNotInPdf).to_owned(), window, cx);
    }

    fn toggle_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(&[Key::Sync], |s| s.sync = !s.sync, window, cx);
    }

    fn sync_changed(&mut self, sync: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.synced = None;
        if !sync {
            for pdf in &self.pdfs {
                pdf.update(cx, |pdf, cx| pdf.mark(vec![], false, cx));
            }
            self.mark_sources(&[], window, cx);
            self.forget_live_marks(cx);
            if let Some(view) = &self.markdown {
                view.update(cx, |view, cx| view.mark(0..0, cx));
            }
        }
        self.selected_source = None;
    }

    /// 什么时候自动编译：保存时，写的时候。
    fn build_when(&mut self, saving: bool, typing: bool, window: &mut Window, cx: &mut Context<Self>) {
        // 不自动编译时，别的设置留着
        let keys = if saving { &[Key::AutoBuild, Key::LatexLive, Key::LatexStandby][..] } else { &[Key::AutoBuild] };
        let change = |s: &mut Settings| {
            s.auto_build = saving;
            if saving {
                // 边写边编译要靠等着的引擎；关掉它不影响加速
                (s.latex_live, s.latex_standby) = (typing, s.latex_standby || typing);
            }
        };
        self.change_settings(keys, change, window, cx);
    }

    fn toggle_auto_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(&[Key::AutoClose], |s| s.auto_close = !s.auto_close, window, cx);
    }

    /// 标签被拖到另一组以后，让它成为当前标签，可以接着编辑。
    fn follow_moved_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.tabs.iter().filter_map(|tab| Some((tab.entity_id(), self.node_of(tab, cx)?))).collect();
        let old = std::mem::replace(&mut self.groups, groups);
        let moved = |tab: &&Entity<Tab>| {
            let id = tab.entity_id();
            old.get(&id).is_some_and(|node| self.groups.get(&id).is_some_and(|now| now != node))
        };
        if let Some(tab) = self.tabs.iter().find(moved).cloned() {
            self.show(&tab, window, cx);
        }
    }

    fn activate(&mut self, tab: Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.as_ref() != Some(&tab) && self.tabs.contains(&tab) {
            self.active = Some(tab);
            self.update_outline(Duration::ZERO, cx);
            self.update_markdown(window, cx);
            // 分区正在换标签，等它换完
            cx.defer_in(window, |this, window, cx| {
                this.follow_live(window, cx);
                this.mark_live(cx);
                this.follow_preview(window, cx);
            });
            cx.notify();
        }
    }

    fn update_outline(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone() else {
            self.outline_task = None;
            return self.outline.update(cx, |o, cx| o.set(vec![], cx));
        };
        self.outline_task = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = Self::outline_now(&this, tab, cx).await;
        }));
    }

    /// 记住打开着的项目和文件，下次启动时恢复。
    fn remember(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let memory = self.memory(cx);
        self.store(memory, window, cx);
    }

    fn memory(&self, cx: &App) -> Memory {
        let files: Vec<_> = self.tabs.iter().filter_map(|tab| tab.read(cx).path.clone()).collect();
        let folder = self.root(cx).map(Path::to_owned);
        let project = folder.clone().map(|path| Project {
            path,
            kind: self.kind,
            engine: self.engine,
            entry: self.entry.clone(),
            main: self.main.clone(),
            references: self.files.read(cx).references().to_vec(),
            files: files.clone(),
            folded: self
                .files
                .read(cx)
                .folded()
                .chain(self.outline.read(cx).is_folded().then_some(Section::Outline))
                .collect(),
            outs: self.out_windows(cx),
        });
        Memory { files, folder, project }
    }

    fn store(&mut self, memory: Memory, window: &mut Window, cx: &mut Context<Self>) {
        let session = cx.global_mut::<Session>();
        let result = session
            .set("files", memory.files)
            .and_then(|()| session.set("folder", memory.folder))
            .and_then(|()| memory.project.map_or(Ok(()), |project| session.remember_project(project, false)));
        self.report_state(result, window, cx);
    }

    fn report_state(&self, result: std::io::Result<()>, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = result {
            let text = fill(t(Msg::NoticeStateFailed), &[("error", &e)]);
            self.notify_user(NotificationType::Warning, text, window, cx);
        }
    }

    // ---- 保存 ----

    /// 保存一个标签；`save_as` 或者还没有名字时先问存在哪里。返回有没有存好。
    pub fn save(&mut self, tab: Entity<Tab>, save_as: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        cx.spawn_in(window, async move |this, cx| {
            // 出错只可能是窗口已经关了
            let how = if save_as { Saving::As } else { Saving::Asked };
            Self::save_steps(&this, &tab, how, cx).await.unwrap_or(false)
        })
    }

    /// 自动保存：只存有名字、改过、磁盘上也没有被别人改过的。
    fn auto_save(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        let ready = {
            let tab = tab.read(cx);
            tab.dirty() && tab.path.is_some() && !tab.conflict && tab.stamp.is_some()
        };
        if !ready || self.closing || !cx.global::<Session>().settings().auto_save {
            return;
        }
        let tab = tab.clone();
        cx.spawn_in(window, async move |this, cx| {
            let _ = Self::save_steps(&this, &tab, Saving::Auto, cx).await;
        })
        .detach();
    }

    fn toggle_auto_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(&[Key::AutoSave], |s| s.auto_save = !s.auto_save, window, cx);
    }

    async fn save_steps(
        this: &WeakEntity<Self>,
        tab: &Entity<Tab>,
        how: Saving,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool> {
        if tab.read_with(cx, |tab, _| tab.saving || (tab.locked() && how != Saving::As)) {
            return Ok(false);
        }
        let (old, stamp, name) = tab.read_with(cx, |tab, _| (tab.path.clone(), tab.stamp, tab.name()));
        let path = match old.clone().filter(|_| how != Saving::As) {
            Some(path) => {
                // 磁盘上的文件和我们上次见到的不同，就先问
                let checked = cx.background_spawn({
                    let path = path.clone();
                    async move {
                        match stamp {
                            Some(stamp) => file::changed(&path, &stamp).map(|c| c == Change::Modified),
                            None => path.try_exists(),
                        }
                    }
                });
                // 查不了就不拦：真有问题的话，下面写文件也会失败并报告
                if checked.await.unwrap_or(false) {
                    if how == Saving::Auto {
                        // 提示用户，等用户自己决定
                        this.update_in(cx, |this, window, cx| this.check_disk(true, window, cx))?;
                        return Ok(false);
                    }
                    let answer = this.update_in(cx, |_, window, cx| {
                        window.prompt(
                            PromptLevel::Warning,
                            &fill(t(Msg::PromptChanged), &[("name", &name)]),
                            Some(t(Msg::PromptChangedDetail)),
                            &[PromptButton::new(t(Msg::PromptOverwrite)), PromptButton::cancel(t(Msg::PromptCancel))],
                            cx,
                        )
                    })?;
                    if answer.await != Ok(0) {
                        return Ok(false);
                    }
                }
                path
            }
            None => match Self::ask_path(this, tab, cx).await? {
                Some(path) => path,
                None => return Ok(false),
            },
        };

        let (text, format) = tab.update(cx, |tab, cx| {
            tab.saving = true;
            (tab.text(cx), tab.format)
        });
        let written = cx.background_spawn({
            let (path, text) = (path.clone(), text.clone());
            async move { file::save(&path, &text.to_string(), format) }
        });
        let result = written.await;
        this.update_in(cx, |this, window, cx| {
            tab.update(cx, |tab, _| tab.saving = false);
            match result {
                Ok(stamp) => {
                    tab.update(cx, |tab, cx| {
                        tab.save_failed = false;
                        tab.saved(path.clone(), text, stamp, cx);
                        // 存的时候又改了
                        if tab.dirty() {
                            tab.save_later(cx);
                        }
                    });
                    if old.as_ref() != Some(&path) {
                        // 用户自己选的位置，在项目以外也接着改
                        tab.update(cx, |tab, _| tab.allowed = true);
                        this.classify(tab, cx);
                        this.refresh_files(cx);
                        this.remember(window, cx);
                    } else {
                        this.detect(cx);
                        this.update_library(cx);
                        this.refresh_git(cx);
                    }
                    this.find_programs(window, cx);
                    let settings = cx.global::<Session>().settings_file() == Some(&*path);
                    if settings {
                        this.reload_settings(window, cx);
                    }
                    let auto =
                        !settings && cx.global::<Session>().settings().auto_build && !this.saving_all && !this.closing;
                    let shown = this.live_covers(&path) && !this.wants_pdf(&path, cx);
                    if auto && this.builds_on_save(&path) && !shown && !tab.read(cx).reference {
                        // 自动保存只管存，LaTeX 和 Quarto 的 PDF 由边写边编译来更新
                        if how == Saving::Auto && (is_tex_source(&path) || this.updates_quarto(&path, cx)) {
                            this.build_after_pause(window, cx);
                        } else {
                            this.hurry_latex(&path);
                            this.build(false, window, cx);
                        }
                    }
                    true
                }
                Err(_) if how == Saving::Auto && tab.read(cx).save_failed => false,
                Err(e) => {
                    tab.update(cx, |tab, _| tab.save_failed = how == Saving::Auto);
                    let text = fill(t(Msg::NoticeSaveFailed), &[("name", &display_name(&path)), ("error", &e)]);
                    this.notify_user(NotificationType::Error, text, window, cx);
                    false
                }
            }
        })
    }

    /// 问存在哪里。覆盖已有文件时由系统的窗口确认。
    async fn ask_path(
        this: &WeakEntity<Self>,
        tab: &Entity<Tab>,
        cx: &mut AsyncWindowContext,
    ) -> Result<Option<PathBuf>> {
        let answer = this.update_in(cx, |this, _, cx| {
            let tab = tab.read(cx);
            let parent = tab.path.as_deref().and_then(Path::parent).or(this.root(cx));
            let dir = parent.map(Path::to_owned).or_else(std::env::home_dir).unwrap_or_default();
            let name = if tab.path.is_some() { tab.name().to_string() } else { format!("{}.md", tab.name()) };
            cx.prompt_for_new_path(&dir, Some(&name))
        })?;
        let path = match answer.await {
            Ok(Ok(Some(path))) => path,
            Ok(Err(e)) => {
                this.update_in(cx, |this, window, cx| this.dialog_failed(&e, window, cx))?;
                return Ok(None);
            }
            _ => return Ok(None),
        };
        // 两个标签写同一个文件，后存的会盖掉先存的
        let taken = this.update_in(cx, |this, window, cx| {
            let other = this.find(&path, cx).is_some_and(|other| other != *tab) || in_other_window(&path, window, cx);
            if other {
                let text = fill(t(Msg::NoticeAlreadyOpen), &[("name", &display_name(&path))]);
                this.notify_user(NotificationType::Warning, text, window, cx);
            }
            other
        })?;
        Ok((!taken).then_some(path))
    }

    fn dialog_failed(&mut self, error: &dyn std::fmt::Display, window: &mut Window, cx: &mut Context<Self>) {
        let text = fill(t(Msg::NoticeDialogFailed), &[("error", error)]);
        self.notify_user(NotificationType::Error, text, window, cx);
    }

    /// 看看打开着的文件有没有被别的程序改过。`tell` 是重新读取以后要不要告诉用户。
    fn check_disk(&mut self, tell: bool, window: &mut Window, cx: &mut Context<Self>) {
        // 可能刚建好 `.venv`，或者改了 `.overglyph.toml`
        self.find_programs(window, cx);
        let watched: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| !tab.read(cx).saving)
            .filter_map(|tab| Some((tab.clone(), tab.read(cx).path.clone()?, tab.read(cx).stamp?)))
            .collect();
        let work = cx.background_spawn(async move {
            let mut found = vec![];
            for (tab, path, stamp) in watched {
                match file::changed(&path, &stamp) {
                    Ok(Change::Deleted) => found.push((tab, stamp, None)),
                    // 正在被写、读到一半的内容可能不是文本，下次再看
                    Ok(Change::Modified) => {
                        if let Ok(loaded) = file::load(&path) {
                            found.push((tab, stamp, Some(loaded)));
                        }
                    }
                    _ => {}
                }
            }
            found
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                for (tab, stamp, loaded) in found {
                    let (current, dirty, saving, conflict, name) = {
                        let t = tab.read(cx);
                        (t.stamp, t.dirty(), t.saving, t.conflict, t.name())
                    };
                    // 查的时候刚好保存了，结果就过时了
                    if current != Some(stamp) || saving || !this.tabs.contains(&tab) {
                        continue;
                    }
                    let locked = tab.read(cx).locked();
                    let msg = match loaded {
                        // 只是参考，不用我们替它存回去
                        None if locked => {
                            tab.update(cx, |tab, _| tab.stamp = None);
                            Msg::NoticeReferenceDeleted
                        }
                        None => {
                            tab.update(cx, |tab, cx| tab.deleted(cx));
                            Msg::NoticeDeleted
                        }
                        Some(loaded) if !dirty => {
                            tab.update(cx, |tab, cx| tab.reload(loaded, window, cx));
                            if cx.global::<Session>().settings_file() == tab.read(cx).path.as_deref() {
                                this.reload_settings(window, cx);
                            }
                            if locked || !tell {
                                continue;
                            }
                            Msg::NoticeReloaded
                        }
                        Some(_) if !conflict => {
                            tab.update(cx, |tab, _| tab.conflict = true);
                            Msg::NoticeChangedUnsaved
                        }
                        Some(_) => continue,
                    };
                    this.notify_user(NotificationType::Info, fill(t(msg), &[("name", &name)]), window, cx);
                }
            });
        })
        .detach();
    }

    // ---- 关闭 ----

    /// 关掉一些标签，有没保存的先问。返回是不是都关了。
    pub fn close(&mut self, tabs: Vec<Entity<Tab>>, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if self.closing {
            return Task::ready(false);
        }
        let dirty: Vec<_> = tabs.iter().filter(|tab| tab.read(cx).dirty()).cloned().collect();
        if dirty.is_empty() {
            self.remove(&tabs, window, cx);
            return Task::ready(true);
        }
        self.closing = true;
        let message = match &dirty[..] {
            [one] => fill(t(Msg::PromptUnsavedOne), &[("name", &one.read(cx).name())]),
            many => fill(t(Msg::PromptUnsavedMany), &[("n", &many.len())]),
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            Some(t(Msg::PromptUnsavedDetail)),
            &[
                PromptButton::ok(t(Msg::PromptSave)),
                PromptButton::new(t(Msg::PromptDiscard)),
                PromptButton::cancel(t(Msg::PromptCancel)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let mut go = match answer.await {
                Ok(0) => {
                    let mut all = true;
                    for tab in dirty {
                        let Ok(saved) = this.update_in(cx, |this, window, cx| this.save(tab, false, window, cx)) else {
                            return false;
                        };
                        all = saved.await;
                        if !all {
                            break;
                        }
                    }
                    all
                }
                Ok(1) => true,
                _ => false,
            };
            let _ = this
                .update_in(cx, |this, window, cx| {
                    this.closing = false;
                    if go {
                        this.remove(&tabs, window, cx);
                    }
                })
                .inspect_err(|_| go = false);
            go
        })
    }

    fn remove(&mut self, tabs: &[Entity<Tab>], window: &mut Window, cx: &mut Context<Self>) {
        let node = self.active.as_ref().and_then(|tab| self.node_of(tab, cx));
        self.tabs.retain(|tab| !tabs.contains(tab));
        for tab in tabs {
            tab.update(cx, |tab, cx| tab.forget_draft(cx));
            if self.active.as_ref() == Some(tab) {
                self.active = None;
            }
            self.dock.update(cx, |dock, cx| dock.remove(tab.entity_id(), cx));
        }
        if self.active.is_none() {
            // 接着看同一组里露出来的那个；那一组没有了，就看别的组
            let groups = self.dock.read(cx).groups(cx);
            let shown = groups.iter().filter(|group| group.zone == Zone::Edit);
            let shown = shown.min_by_key(|group| (Some(group.node) != node, group.out)).and_then(|group| group.shown);
            match self.tabs.iter().find(|tab| Some(tab.entity_id()) == shown).cloned() {
                Some(tab) => self.show(&tab, window, cx),
                None => {
                    self.focus.focus(window, cx);
                    self.update_outline(Duration::ZERO, cx);
                }
            }
        }
        self.update_markdown(window, cx);
        self.remember(window, cx);
        cx.notify();
    }

    /// 用户要关窗口：没有没保存的就让它关，否则先问，问完自己关。
    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.tabs.iter().any(|tab| tab.read(cx).dirty()) {
            // 拆出来的窗口可能刚移动过
            self.remember(window, cx);
            return true;
        }
        self.close_window(window, cx).detach();
        false
    }

    /// 处理完没保存的内容后关掉窗口。返回有没有关。
    pub fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        // 只处理没保存的：其他标签留着，下次启动时还要打开
        let dirty = self.tabs.iter().filter(|tab| tab.read(cx).dirty()).cloned().collect();
        let before = self.memory(cx);
        let closed = self.close(dirty, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let closed = closed.await;
            if closed {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.store(before, window, cx);
                    window.remove_window();
                });
            }
            closed
        })
    }

    // ---- 命令 ----

    fn ask_open(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let directories = ask != Ask::Files;
        let options = PathPromptOptions { files: !directories, directories, multiple: !directories, prompt: None };
        let answer = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(Ok(Some(paths))) if ask == Ask::Reference => this.add_references(paths, window, cx),
                Ok(Ok(Some(paths))) => this.open_paths(paths, window, cx),
                Ok(Err(e)) => this.dialog_failed(&e, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    fn save_active(&mut self, save_as: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active.clone() {
            self.save(tab, save_as, window, cx).detach();
        }
    }

    fn step_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active.as_ref().map(|tab| tab.entity_id()) else { return };
        let Some(group) = self.dock.read(cx).group_of(id, cx) else { return };
        let (n, at) = (group.panels.len(), group.panels.iter().position(|other| *other == id).unwrap_or(0));
        let next = group.panels[(at + if forward { 1 } else { n - 1 }) % n];
        let next = self.tabs.iter().find(|tab| tab.entity_id() == next);
        if let Some(tab) = next.cloned() {
            self.show(&tab, window, cx);
        }
    }

    fn split(&mut self, beside: Beside, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone() else { return };
        let id = tab.entity_id();
        if self.dock.read(cx).group_of(id, cx).is_none_or(|group| group.panels.len() < 2) {
            return self.notify_user(NotificationType::Info, t(Msg::NoticeSplitAlone).to_owned(), window, cx);
        }
        self.dock.update(cx, |dock, cx| dock.split(id, beside, cx));
        self.show(&tab, window, cx);
    }

    /// 写完 `\begin{…}` 的右括号，补上 `\end`，光标停在中间。右括号可能是编辑器先补好、这时只是跳过去的，
    /// 所以看按键，不看内容有没有变。
    fn close_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closing_brace || !cx.global::<Session>().settings().auto_close {
            return;
        }
        let Some(tab) = self.active.as_ref().map(|tab| tab.read(cx)).filter(|tab| !tab.locked()) else { return };
        let language = tab.language;
        let editor = tab.editor.clone();
        let mut focused = false;
        let Some(active) = self.active.clone() else { return };
        self.in_window_of(&active, window, cx, |window, cx| focused = editor.focus_handle(cx).is_focused(window));
        if !focused || !editor.read(cx).selected_range().is_empty() {
            return;
        }
        let (text, cursor) = (editor.read(cx).text().to_string(), editor.read(cx).cursor());
        let unit = " ".repeat(cx.global::<Session>().settings().tab_width);
        let Some((before, after)) = complete::close_environment(&text, cursor, language, &unit) else { return };
        self.closing_brace = false;
        editor.update(cx, |e, cx| {
            let at = cursor + before.len();
            e.replace(before + &after, window, cx);
            e.set_selected_range(at..at, cx);
        });
    }

    fn toggle_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.as_ref().map(|tab| tab.read(cx)).filter(|tab| !tab.locked()) else { return };
        let language = tab.language;
        tab.editor.clone().update(cx, |e, cx| {
            let Some(edit) = comment::toggle(&e.text().to_string(), e.selected_range(), language) else { return };
            e.set_selected_range(edit.range, cx);
            e.replace(edit.text, window, cx);
            e.set_selected_range(edit.selection, cx);
        });
    }

    fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(&[Key::Wrap], |s| s.wrap = !s.wrap, window, cx);
    }

    fn toggle_dark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let look = if cx.theme().mode.is_dark() { Look::Light } else { Look::Dark };
        self.change_settings(&[Key::Theme], |s| s.theme = look, window, cx);
    }

    fn switch_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language = if i18n::lang() == Lang::Zh { Interface::En } else { Interface::Zh };
        self.change_settings(&[Key::Language], |s| s.language = language, window, cx);
    }

    /// 重建菜单，让所有窗口跟上。
    fn refresh_menus(&self, cx: &mut Context<Self>) {
        set_menus(cx);
        // 更新途中不能再更新自己，等这一步做完
        cx.defer(|cx| {
            for (_, workspace) in cx.global::<Session>().windows.clone() {
                let _ = workspace.update(cx, |w, cx| w.reload_menu(cx));
            }
            cx.refresh_windows();
        });
    }

    fn status(&self, cx: &mut Context<Self>) -> StatusBar {
        let bar = StatusBar::new();
        let bar = if cx.global::<Session>().recovery_works() {
            bar
        } else {
            bar.left(div().text_color(cx.theme().warning).child(t(Msg::StatusRecoveryOff)))
        };
        let bar = self.git_status(bar, cx);
        let bar = match &self.active {
            Some(tab) => Self::document_status(bar, tab.read(cx), cx),
            None => bar,
        };
        let bar = self.build_status(bar, cx);
        let bar = match self.live_button(cx) {
            Some(button) => bar.left(button),
            None => bar,
        };
        let bar = match self.environment_button(cx) {
            Some(button) => bar.right(button),
            None => bar,
        };
        bar.when(self.root(cx).is_some(), |bar| bar.right(self.kind_button(cx)))
    }

    /// 编译到哪一步，有几个问题。正在编译时点一下停止，之后点一下看问题。
    fn build_status(&self, bar: StatusBar, cx: &mut Context<Self>) -> StatusBar {
        let bar = match &self.blocked {
            Some(blocked) if self.build != BuildState::Running => {
                let label = Button::new("live-off").ghost().xsmall().label(blocked.label());
                let label = label.text_color(cx.theme().warning).tooltip(t(Msg::CommandCopyBuildReport));
                bar.left(label.on_click(|_, window, cx| window.dispatch_action(Box::new(CopyBuildReport), cx)))
            }
            _ => bar,
        };
        let bar = match self.wait_label() {
            Some(label) => {
                let tip = fill(t(Msg::StatusWaitTip), &[("cpu", &format!("{:.0}", self.wait.cpu))]);
                let tip = if cfg!(windows) { format!("{tip}\n{}", t(Msg::StatusBusyAdvice)) } else { tip };
                let label = Button::new("latex-wait").ghost().xsmall().label(label).tooltip(tip);
                bar.left(label.on_click(|_, window, cx| window.dispatch_action(Box::new(Save), cx)))
            }
            None => bar,
        };
        let button = |label: String| Button::new("build-status").ghost().xsmall().label(label);
        let label = match self.build {
            BuildState::Idle => return bar,
            BuildState::Running => {
                let stop = button(self.building_label()).tooltip(t(Msg::CommandCancelBuild));
                return bar.left(stop.on_click(|_, window, cx| window.dispatch_action(Box::new(CancelBuild), cx)));
            }
            BuildState::Done => t(Msg::StatusBuilt),
            BuildState::Failed => t(Msg::StatusBuildFailed),
        };
        let label = self.build_label(label, cx);
        let show =
            |_: &ClickEvent, window: &mut Window, cx: &mut App| window.dispatch_action(Box::new(ToggleProblems), cx);
        let slow = cfg!(windows) && self.spent.as_ref().is_some_and(|spent| spent.slow.is_some());
        let result = button(label).on_click(show).when(slow, |b| b.tooltip(t(Msg::StatusBusyAdvice)));
        let bar = bar.left(result);
        let Some(held) = self.held.as_ref().filter(|held| !self.is_writing_at(held, cx)) else { return bar };
        let label = held_label(held);
        let (path, line) = (held.file.clone(), held.line - 1);
        let go = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.go_to(path.clone(), Some(line), window, cx);
        });
        let held = Button::new("half-written").ghost().xsmall().label(label).tooltip(t(Msg::StatusHeldTip));
        bar.left(held.text_color(cx.theme().warning).on_click(go))
    }

    /// 用了多久、为什么完整地编译、有几个问题。
    fn build_label(&self, plain: &str, cx: &App) -> String {
        let label = self.spent.as_ref().map_or_else(|| plain.to_owned(), Spent::label);
        let problems = self.problems.read(cx);
        let counts = [(Level::Error, "✕"), (Level::Warning, "⚠")].map(|(level, sign)| (problems.count(level), sign));
        counts.iter().filter(|(n, _)| *n > 0).fold(label, |l, (n, sign)| format!("{l}  {sign} {n}"))
    }

    /// 没有边写边编译时，状态栏里怎么说。给测试用。
    pub fn live_note(&self) -> Option<String> {
        self.blocked.as_ref().map(build::Blocked::label)
    }

    /// 状态栏里关于编译的话：结果，和没写完的提示。给测试用。
    pub fn build_notes(&self, cx: &App) -> (String, Option<String>) {
        let held = self.held.as_ref().filter(|held| !self.is_writing_at(held, cx));
        (self.build_label("", cx), held.map(held_label))
    }

    /// 光标还在没写完的那一段里，就不提示。
    fn is_writing_at(&self, held: &overglyph_tex::quicktex::Held, cx: &App) -> bool {
        let Some(tab) = self.active.as_ref().map(|tab| tab.read(cx)) else { return false };
        if tab.path.as_ref() != Some(&held.file) {
            return false;
        }
        let editor = tab.editor.read(cx);
        let (text, cursor) = (editor.text(), editor.cursor_position().line as usize);
        let (first, last) = (cursor.min(held.line - 1), cursor.max(held.line - 1));
        // 太远了不用一行行看
        last - first < 200 && (first..=last).all(|line| !text.slice_line(line).to_string().trim().is_empty())
    }

    /// 右下角的项目类型，点开可以改。
    fn kind_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (chosen, detected, this) = (self.kind, self.detected, cx.weak_entity());
        let (latex, engine) = (self.kind() == Kind::Latex, self.engine);
        let label = fill(t(Msg::ProjectLabel), &[("kind", &kind_name(self.kind()))]);
        // 指定的已经删了，就和没指定一样
        let entry = self.entry.clone().filter(|entry| latex && entry.is_file());
        let main = entry.clone().or(self.main.clone()).filter(|_| latex);
        let label = main.map_or(label.clone(), |main| format!("{label} · {}", display_name(&main)));
        let root = self.root(cx).map(Path::to_owned).unwrap_or_default();
        let mut mains = self.mains.clone();
        mains.truncate(MAX_MAINS);
        if let Some(entry) = entry.clone().filter(|entry| !mains.contains(entry)) {
            mains.push(entry);
        }
        Button::new("project-kind").ghost().xsmall().label(label).dropdown_menu_with_anchor(
            Anchor::BottomRight,
            move |menu, _, _| {
                let item = |label: String, kind: Option<Kind>| {
                    let this = this.clone();
                    PopupMenuItem::new(label).checked(chosen == kind).on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.set_kind(kind, window, cx));
                    })
                };
                let auto = fill(t(Msg::ProjectAuto), &[("kind", &kind_name(detected))]);
                let kinds = Kind::ALL.map(|kind| item(kind_name(kind).to_owned(), Some(kind)));
                let menu =
                    kinds.into_iter().fold(menu.item(item(auto, None)).separator(), |menu, item| menu.item(item));
                if !latex {
                    return menu;
                }
                let main = |label: String, choice: Option<PathBuf>| {
                    let this = this.clone();
                    PopupMenuItem::new(label).checked(entry == choice).on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.set_entry(choice.clone(), window, cx));
                    })
                };
                let menu = menu.separator().item(main(t(Msg::ProjectMainAuto).to_owned(), None));
                let menu = mains.iter().fold(menu, |menu, path| {
                    let name = path.strip_prefix(&root).unwrap_or(path).display().to_string();
                    menu.item(main(fill(t(Msg::ProjectMain), &[("name", &name)]), Some(path.clone())))
                });
                // 再点一次已经选中的，就回到默认
                Engine::ALL.into_iter().fold(menu.separator(), |menu, other| {
                    let this = this.clone();
                    let choice = (engine != Some(other)).then_some(other);
                    let item = PopupMenuItem::new(other.name()).checked(engine == Some(other));
                    menu.item(item.on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.engine = choice;
                            this.remember(window, cx);
                        });
                    }))
                })
            },
        )
    }

    fn document_status(bar: StatusBar, tab: &Tab, cx: &App) -> StatusBar {
        let editor = tab.editor.read(cx);
        let at = editor.cursor_position();
        // 按字数算列：一个汉字是一列
        let start = editor.text().position_to_offset(&Position::new(at.line, 0));
        let column = editor.text().slice(start..editor.cursor()).chars().count() + 1;
        let position = fill(t(Msg::StatusPosition), &[("line", &(at.line + 1)), ("column", &column)]);
        bar.when(tab.dirty(), |bar| bar.left(t(Msg::StatusUnsaved)))
            .right(position)
            .right(tab.format.encoding.name())
            .right(if tab.format.crlf { "CRLF" } else { "LF" })
            .right(tab.language.name().unwrap_or(t(Msg::DocumentPlain)))
    }
}

/// 哪里没有写完。
fn held_label(held: &overglyph_tex::quicktex::Held) -> String {
    match &held.open {
        Some(what) => fill(t(Msg::StatusOpen), &[("line", &held.line), ("what", what)]),
        None => fill(t(Msg::StatusHeld), &[("line", &held.line)]),
    }
}

impl Spent {
    /// 状态栏里写什么。
    fn label(&self) -> String {
        use overglyph_tex::quicktex::Why;
        let time = self.time.as_secs_f64();
        let what = match () {
            _ if self.old => Msg::StatusBuildFailed,
            _ if !self.saved => Msg::StatusUpdated,
            // 边写边编译已经排好了，直接拿来用的
            _ if time < 0.1 => return t(Msg::StatusUpToDate).to_owned(),
            _ => Msg::StatusBuilt,
        };
        let label = fill(t(Msg::StatusSpent), &[("what", &t(what)), ("time", &format!("{time:.1}"))]);
        let label = match &self.slow {
            Some(slow) => {
                let usual = format!("{:.1}", slow.usual.as_secs_f64());
                fill(t(Msg::StatusSlow), &[("label", &label), ("usual", &usual)])
            }
            None => label,
        };
        let label = if self.reused { fill(t(Msg::StatusCodeReused), &[("label", &label)]) } else { label };
        let why = match self.why {
            None | Some(Why::Asked | Why::Unfinished) => return label,
            Some(Why::First) => Msg::StatusWhyFirst,
            Some(Why::Settings) => Msg::StatusWhySettings,
            Some(Why::Changed) => Msg::StatusWhyChanged,
            Some(Why::Error) => Msg::StatusWhyError,
            Some(Why::Tools) => Msg::StatusWhyTools,
        };
        fill(t(Msg::StatusFull), &[("label", &label), ("why", &t(why))])
    }
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|x| extensions.iter().any(|other| x.eq_ignore_ascii_case(other)))
}

fn is_pdf(path: &Path) -> bool {
    has_extension(path, &["pdf"])
}

/// 改了它，LaTeX 就该重新编译。
fn is_tex_source(path: &Path) -> bool {
    has_extension(path, &["tex", "ltx", "bib", "sty", "cls", "tikz", "def", "bst"])
}

/// 要用户选什么。
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Files,
    Project,
    Reference,
}

fn kind_name(kind: Kind) -> &'static str {
    t(match kind {
        Kind::Quarto => Msg::ProjectQuarto,
        Kind::Latex => Msg::ProjectLatex,
        Kind::Folder => Msg::ProjectFolder,
    })
}

/// 文件在另一个窗口里打开着的话，是哪个窗口、哪个标签。
fn other_window(path: &Path, window: &Window, cx: &App) -> Option<(AnyWindowHandle, Entity<Workspace>, Entity<Tab>)> {
    cx.global::<Session>().windows.iter().filter(|(handle, _)| *handle != window.window_handle()).find_map(
        |(handle, workspace)| {
            let workspace = workspace.upgrade()?;
            // 只读的不算
            let tab = workspace.read(cx).find(path, cx).filter(|tab| !tab.read(cx).locked())?;
            Some((*handle, workspace, tab))
        },
    )
}

fn in_other_window(path: &Path, window: &Window, cx: &App) -> bool {
    other_window(path, window, cx).is_some()
}

fn focus_in_other_window(path: &Path, window: &Window, cx: &mut App) -> bool {
    let Some((handle, workspace, tab)) = other_window(path, window, cx) else { return false };
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |w, cx| w.show(&tab, window, cx));
        });
    });
    true
}

impl Drop for Workspace {
    /// 窗口关了，不能让编译在后台一直跑。
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.active.as_ref().map(|tab| {
            let tab = tab.read(cx);
            format!("{}{}", if tab.dirty() { "● " } else { "" }, tab.name())
        });
        let title = name.map_or_else(|| "Overglyph".to_owned(), |name| format!("{name} — Overglyph"));
        window.set_window_title(&title);

        let weak = cx.weak_entity();
        let title_bar = TitleBar::new()
            .on_close_window(move |_, window, cx| {
                if weak.update(cx, |this, cx| this.should_close(window, cx)).unwrap_or(true) {
                    window.remove_window();
                }
            })
            .child(self.menu_bar.clone())
            .child(div().pr_4().text_sm().text_color(cx.theme().muted_foreground).child(title));

        out::commands(v_flex().size_full(), cx.weak_entity(), window.window_handle())
            .track_focus(&self.focus)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.open_paths(paths.paths().to_vec(), window, cx);
            }))
            .child(title_bar)
            .child(div().relative().flex_1().min_h_0().child(self.dock.clone()).when(
                self.tabs.is_empty() && self.pdfs.is_empty() && self.web.is_none() && self.diff.is_none(),
                |d| {
                    d.child(
                        h_flex()
                            .absolute()
                            .inset_0()
                            .justify_center()
                            .text_color(cx.theme().muted_foreground)
                            .child(t(Msg::WelcomeHint)),
                    )
                },
            ))
            .child(self.status(cx))
    }
}
