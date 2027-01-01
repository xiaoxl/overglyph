//! A window: menu bar, sidebar, tab area and status bar, plus the flows for opening, saving and closing.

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

/// The most main files listed in the menu; others can be chosen in the file tree.
const MAX_MAINS: usize = 12;

/// How long after typing stops to update the outline.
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
pub mod options;
mod out;
mod pictures;
mod settings;
mod sketch;
pub mod tools;
pub mod update;
mod wait;

/// How far the build has got.
#[derive(Clone, Copy, PartialEq)]
enum BuildState {
    Idle,
    Running,
    Done,
    Failed,
}

/// What the build side is doing. It does one thing at a time; saving and typing only say "it changed again".
#[derive(Clone, Copy, PartialEq)]
enum Work {
    Idle,
    /// Building what is saved.
    Build,
    /// Typesetting unsaved LaTeX. `fresh`: what is being typeset is exactly the current text.
    Live {
        fresh: bool,
    },
}

/// How long the last build took.
struct Spent {
    time: Duration,
    /// The build was of the saved files.
    saved: bool,
    /// No new PDF was produced. Even with errors, one often is.
    old: bool,
    /// Why it was a full build.
    why: Option<overglyph_tex::quicktex::Why>,
    /// The machine is busy and much slower than usual.
    slow: Option<wait::Slow>,
    /// The code in the Quarto document was not run.
    reused: bool,
}

/// How to save.
#[derive(Clone, Copy, PartialEq)]
enum Saving {
    /// Requested by the user; ask if there is a problem.
    Asked,
    /// Save to another location.
    As,
    /// Automatic, without disturbing the user; if saving would require asking, don't save yet.
    Auto,
}

/// What to remember: what is open.
struct Memory {
    files: Vec<PathBuf>,
    folder: Option<PathBuf>,
    project: Option<Project>,
}

/// A window.
pub struct Workspace {
    focus: FocusHandle,
    dock: Entity<Dock>,
    menu_bar: Entity<AppMenuBar>,
    files: Entity<Files>,
    /// The project type chosen by the user.
    kind: Option<Kind>,
    /// The detected project type.
    detected: Kind,
    engine: Option<Engine>,
    /// The main LaTeX file chosen by the user.
    entry: Option<PathBuf>,
    /// The files in the project that can be the main file.
    mains: Vec<PathBuf>,
    /// The main file of the last build.
    main: Option<PathBuf>,
    problems: Entity<Problems>,
    /// The terminals, most recently used last.
    consoles: Vec<Entity<Console>>,
    /// Consoles being opened, and the code to run once they are open.
    opening: Vec<(overglyph_terminal::program::Kind, Vec<String>)>,
    /// The Python and R used by the project, and the programs that can be used in the terminal.
    found: environment::Found,
    finding: Task<()>,
    /// The terminal that is installing Jupyter.
    installing: Option<EntityId>,
    /// The open PDFs.
    pdfs: Vec<Entity<PdfView>>,
    /// The preview of a single picture.
    sketching: Option<sketch::Sketching>,
    markdown: Option<Entity<MarkdownView>>,
    plots: Option<Entity<PlotsView>>,
    web: Option<Entity<WebPanel>>,
    /// Quarto's live preview.
    live: Option<live::Live>,
    /// The Quarto file or web page the user has rendered, updated automatically after saving.
    rendered: Option<PathBuf>,
    /// Which `.qmd` files were made into PDFs, and where the PDFs are. While a PDF is open, it is updated after saving.
    rendered_pdfs: HashMap<PathBuf, PathBuf>,
    /// Which files were rendered to web pages, and where the pages are.
    made_pages: HashMap<PathBuf, PathBuf>,
    /// Tabs whose rendered output has been looked for since they were opened; it is shown automatically only once per
    /// opening.
    looked: HashSet<EntityId>,
    /// Which kind of preview was last viewed for each file.
    watched: HashMap<EntityId, PanelId>,
    /// Which previews were showing a moment ago.
    previewed: Vec<PanelId>,
    /// Which line of which tab the preview was last aligned to; `None` means the next scroll is caused by the preview.
    scrolled: Option<(EntityId, Option<usize>)>,
    /// Which part of which tab was last marked in the preview.
    selected_source: Option<(EntityId, std::ops::Range<usize>)>,
    build: BuildState,
    /// Cancels the most recent build.
    cancel: Cancel,
    build_task: Task<()>,
    /// Saved again during a build, so build once more when it finishes.
    build_again: bool,
    /// Typed again while busy, so typeset the unsaved text once more.
    write_again: bool,
    /// What is being done, and the sequence number of that work.
    work: Work,
    turn: usize,
    /// How long the last build took.
    spent: Option<Spent>,
    /// The half-written place that kept the PDF from being updated.
    held: Option<overglyph_tex::quicktex::Held>,
    /// Why there is no live build while typing.
    blocked: Option<build::Blocked>,
    /// Main files that have been built once on the user's behalf.
    begun: HashSet<PathBuf>,
    /// Quarto documents whose PDF can only be updated after saving.
    saved_only: HashSet<PathBuf>,
    /// The user is waiting for the result, so the build gets a slightly higher priority.
    hurry: Option<host::urgency::Hurry>,
    /// How long the current work has taken, and whether the machine is busy.
    wait: wait::Wait,
    /// How long an update usually takes for each main file.
    usual: HashMap<PathBuf, Duration>,
    /// Waits for typing to pause.
    pause: Task<()>,
    /// The last LaTeX document built, holding the engine standing by for the next build.
    latex: Option<overglyph_tex::quicktex::Session>,
    /// Typesets the LaTeX generated by Quarto; taken out while rendering and put back afterwards.
    typesetter: Option<overglyph_quarto::engine::Typesetter>,
    /// The settings page, while it is open.
    options: WeakEntity<options::SettingsView>,
    /// A closing brace was just pressed; waiting for it to be inserted.
    closing_brace: bool,
    /// The user has been told that there are no automatic builds because the folder is not trusted.
    trust_explained: bool,
    /// We opened the problems panel, so we close it once the problems are fixed.
    opened_problems: bool,
    /// Which file was last rendered and how long it took, used to decide whether to run its code again on save.
    render_time: Option<(PathBuf, Duration)>,
    /// Which lines of which tab were last looked up in the PDF.
    synced: Option<(EntityId, std::ops::RangeInclusive<usize>)>,
    /// The lines last selected in the text, used to tell whether the selection changed.
    chosen: Option<(EntityId, std::ops::RangeInclusive<usize>)>,
    outline: Entity<Outline>,
    find: Entity<Find>,
    git: Entity<GitPanel>,
    /// Stops the running Git command.
    git_cancel: Cancel,
    /// Checking for changes right now; whether to check again afterwards.
    git_looking: bool,
    git_look_again: bool,
    /// A commit waits for the name and email.
    git_commit_waits: bool,
    diff: Option<Entity<DiffView>>,
    diff_task: Task<()>,
    history_task: Task<()>,
    /// Labels, references and files used for completion.
    library: Rc<RefCell<Library>>,
    indexing: Task<()>,
    watch: Option<Watch>,
    watching: Task<()>,
    tabs: Vec<Entity<Tab>>,
    active: Option<Entity<Tab>>,
    /// The group each tab was last in, used to notice when the user drags it elsewhere.
    groups: HashMap<EntityId, NodeId>,
    /// The tab used by "open beside": opening something else replaces it.
    side: Option<Entity<Tab>>,
    untitled: usize,
    /// Saving all files before a build, so don't start a build for each one saved.
    saving_all: bool,
    /// Tabs the user has just asked to close; there may be several at once, so ask about them together.
    asked_to_close: Vec<Entity<Tab>>,
    /// Already asking whether to save, so don't ask again.
    closing: bool,
    outline_task: Option<Task<()>>,
    /// Windows detached last time that have not all been restored yet.
    outs: Vec<out::Waiting>,
    /// Which main file, and the numbers from building it; `None` if it has never been built.
    evidence: Option<(PathBuf, Option<Evidence>)>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    /// Creates the contents of an empty window.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let files = cx.new(Files::new);
        let outline = cx.new(Outline::new);
        let problems = cx.new(Problems::new);
        let find = cx.new(|cx| Find::new(window, cx));
        let git = cx.new(|cx| GitPanel::new(window, cx));
        let side = [vec![(&files).into(), (&find).into(), (&git).into()], vec![(&outline).into()]];
        let dock =
            cx.new(|cx| Dock::new(side, vec![(&problems).into()], window, cx).expect("the initial layout is fixed"));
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
                    // The character may or may not have been inserted already; if not, look again when the editor
                    // changes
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
            sketching: None,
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
            options: WeakEntity::new_invalid(),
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
            git_commit_waits: false,
            diff: None,
            diff_task: Task::ready(()),
            history_task: Task::ready(()),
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

    /// The open tabs.
    pub fn tabs(&self) -> &[Entity<Tab>] {
        &self.tabs
    }

    /// The current tab.
    pub fn active(&self) -> Option<&Entity<Tab>> {
        self.active.as_ref()
    }

    /// The outline panel.
    pub fn outline(&self) -> &Entity<Outline> {
        &self.outline
    }

    /// The file tree panel.
    pub fn files(&self) -> &Entity<Files> {
        &self.files
    }

    /// The current project's folder.
    pub fn root<'a>(&self, cx: &'a App) -> Option<&'a Path> {
        self.files.read(cx).root()
    }

    /// The current project's type: chosen by the user, or detected.
    pub fn kind(&self) -> Kind {
        self.kind.unwrap_or(self.detected)
    }

    /// The tab area.
    pub fn dock(&self) -> &Entity<Dock> {
        &self.dock
    }

    /// Reloads the menu contents.
    pub fn reload_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
        cx.notify();
    }

    /// Shows a notification.
    pub fn notify_user(&self, kind: NotificationType, text: String, window: &mut Window, cx: &mut App) {
        window.push_notification(Notification::new().message(text).with_type(kind), cx);
    }

    // ---- Opening ----

    /// Creates an empty file.
    pub fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.untitled += 1;
        self.add_tab(Source::New(self.untitled), None, window, cx);
    }

    /// Recovers content that was not saved last time.
    pub fn restore(&mut self, draft: overglyph_core::recovery::Draft, window: &mut Window, cx: &mut Context<Self>) {
        if draft.path.is_none() {
            self.untitled += 1;
        }
        self.add_tab(Source::Draft(draft, self.untitled), None, window, cx);
    }

    /// Opens a project in place of the current one. Returns whether it was opened; it is not if the user doesn't want
    /// to close unsaved files.
    pub fn open_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let old = self.root(cx).map(Path::to_owned);
        if old.as_ref() == Some(&path) {
            return Task::ready(true);
        }
        let before = self.memory(cx);
        // Files opened while there was no project stay open
        let tabs = if old.is_some() { self.tabs.clone() } else { vec![] };
        let closed = if tabs.is_empty() { Task::ready(true) } else { self.close(tabs, window, cx) };
        cx.spawn_in(window, async move |this, cx| {
            if !closed.await {
                return false;
            }
            let files = this.update_in(cx, |this, window, cx| {
                // Closing the tabs would be remembered as nothing being open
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
            // Don't wait for the user's answer; open the files that follow first
            let _ = this.update_in(cx, |this, window, cx| {
                this.files_restored(window, cx);
                this.welcome_folder(window, cx);
            });
            true
        })
    }

    /// Switches to this project and returns the files it had open last time.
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
        self.close_sketch(cx);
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

    /// Opens some files or folders. Files already open are just switched to; the first folder is the project and the
    /// rest are references.
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.open(paths, false, window, cx).detach();
    }

    /// `beside`: open beside the current tab, which stays current.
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
        // Reference files are read-only, so it doesn't matter if another window has them open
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

    /// The tab holding this file.
    pub fn find(&self, path: &Path, cx: &App) -> Option<Entity<Tab>> {
        let same = |other: &Path| {
            other == path || matches!((other.canonicalize(), path.canonicalize()), (Ok(a), Ok(b)) if a == b)
        };
        self.tabs.iter().find(|tab| tab.read(cx).path.as_deref().is_some_and(same)).cloned()
    }

    /// Opens a file and jumps to a line (starting from 0).
    pub fn go_to(&mut self, path: PathBuf, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_part(path, line, 0..0, window, cx);
    }

    /// Opens a file and selects a range of bytes within a line (starting from 0).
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
                        // It may have been edited since the search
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

    /// Opens the command palette; does nothing if a dialog is already open.
    pub fn show_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<CommandState>> {
        (!window.has_active_dialog(cx)).then(|| crate::palette::open(window, cx).1)
    }

    /// Switches to a tab.
    pub fn show(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |dock, cx| dock.focus(tab.entity_id(), window, cx));
        self.activate(tab.clone(), window, cx);
    }

    /// Creates a tab and puts it after `after`, or after the current tab if that is not given.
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
            // A tab was revealed in another group (after a split, for example); the current tab is not affected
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
                // It is checked again once typing pauses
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
        // For the line and column in the status bar; the blinking cursor triggers this too, but the window has to be
        // redrawn then anyway
        let editor = tab.read(cx).editor.clone();
        self._subscriptions.push(cx.observe_in(&editor, window, {
            let tab = tab.downgrade();
            move |this, _, window, cx| {
                if let Some(tab) = tab.upgrade().filter(|tab| this.active.as_ref() == Some(tab)) {
                    this.close_environment(window, cx);
                    if this.held.is_some() {
                        this.show_held(cx);
                    }
                    // Something else was selected in the text, so what the preview marked here is out of date
                    let selected = tab.read(cx).selected_lines(cx).map(|lines| (tab.entity_id(), lines));
                    if this.chosen != selected {
                        if selected.is_some() && !tab.read(cx).marks().is_empty() {
                            // Only clear the marks, don't scroll
                            tab.update(cx, |tab, cx| tab.mark(vec![], window, cx));
                        }
                        this.chosen = selected;
                    }
                    this.sync_selection(&tab, cx);
                    this.sync_markdown(&tab, cx);
                    this.sync_live(&tab, cx);
                    this.follow_sketch(window, cx);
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

    // ---- Opening beside ----

    fn node_of(&self, tab: &Entity<Tab>, cx: &App) -> Option<NodeId> {
        self.dock.read(cx).group_of(tab.entity_id(), cx).map(|group| group.node)
    }

    /// The tab on the side; `None` if it has been closed or merged into the same group as the one being edited.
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

    /// Moves a tab that is already open to the side; if it is already in another group, it stays where it is.
    fn show_beside(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(writing) = self.active.clone() else { return self.show(tab, window, cx) };
        if *tab == writing {
            // If it is alone in its group, there is nothing left to view side by side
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

    /// Puts a tab on the side, replacing the one that was there (kept if it has been modified), then returns to the tab
    /// being written in.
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
        // There is already a preview on the right; another column would be too narrow
        let below = self.dock.read(cx).group_in(Zone::Preview, cx).is_some();
        let beside = if below { Beside::Below } else { Beside::Right };
        match &old {
            Some(old) if self.node_of(old, cx) == self.node_of(tab, cx) => {}
            Some(old) => self.dock.update(cx, |dock, cx| dock.move_after(id, old.entity_id(), cx)),
            None => self.dock.update(cx, |dock, cx| dock.split(id, beside, cx)),
        }
        self.side = Some(tab.clone());
        let old = old.filter(|old| !old.read(cx).dirty() && !old.read(cx).allowed);
        // The tab being viewed is the one on the side: focus follows to the new tab
        let stay = old.as_ref() != Some(writing) && self.node_of(tab, cx) != self.node_of(writing, cx);
        self.show(if stay { writing } else { tab }, window, cx);
        if let Some(old) = old {
            self.remove(&[old], window, cx);
        }
    }

    // ---- Projects and references ----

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
                // If a reference is already open on the side, keep viewing them there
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

    /// Adds folders to the references; files mixed in with them are simply opened.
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

    /// When there is a project, every file outside it is a reference.
    fn is_reference(&self, path: &Path, cx: &App) -> bool {
        let settings = cx.global::<Session>().settings_file();
        settings != Some(path) && self.root(cx).is_some_and(|root| !project::contains(root, path))
    }

    fn classify(&self, tab: &Entity<Tab>, cx: &mut Context<Self>) {
        let reference = tab.read(cx).path.as_deref().is_some_and(|path| self.is_reference(path, cx));
        tab.update(cx, |tab, cx| tab.set_reference(reference, cx));
    }

    fn allow_edit(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        // If it can already be edited in another window, edit it there, so the two don't overwrite each other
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

    /// Checks again what kind of project this is.
    fn detect(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else { return };
        let work = cx.background_spawn({
            let root = root.clone();
            async move { (project::detect(&root), project::main_files(&root)) }
        });
        cx.spawn(async move |this, cx| {
            let (kind, mains) = work.await;
            let _ = this.update(cx, |this, cx| {
                // The project may have been switched while waiting
                if this.root(cx) == Some(&root) && (this.detected != kind || this.mains != mains) {
                    (this.detected, this.mains) = (kind, mains);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Sets the project type; `None` means detect it automatically.
    pub fn set_kind(&mut self, kind: Option<Kind>, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.remember(window, cx);
        cx.notify();
    }

    /// Sets the main LaTeX file; `None` means it depends on which file is being written.
    pub fn set_entry(&mut self, entry: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.entry = entry;
        self.update_library(cx);
        self.remember(window, cx);
        cx.notify();
    }

    // ---- Building ----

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
                // A terminal may be showing there
                dock.set_open(Edge::Bottom, true, cx);
                dock.select(id, cx);
            }
        });
    }

    // ---- PDF ----

    /// The open PDFs.
    pub fn pdfs(&self) -> &[Entity<PdfView>] {
        &self.pdfs
    }

    /// The problems panel.
    pub fn problems(&self) -> &Entity<Problems> {
        &self.problems
    }

    /// Shows a PDF, reloading it if it is already open. It goes beside the file being written and does not take the
    /// focus.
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

    /// Where the cursor is in the text. `None` when sync is turned off.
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

    /// Marks these lines (starting from 1) in the open source files.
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

    /// Marks the matching lines in the PDF when text is selected. This is also called on every cursor blink, so it
    /// returns right away if nothing changed.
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

    /// Finds the cursor's line in the PDF.
    fn show_in_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.clone() else { return };
        let line = tab.read(cx).editor.read(cx).cursor_position().line as usize + 1;
        let path = tab.read(cx).path.clone();
        // The web preview and the PDF may be open at the same time
        let in_web = self.show_in_live(&tab, line, cx);
        for pdf in self.pdfs.clone() {
            let spot = pdf.read(cx).sync().and_then(|sync| sync.nearest(path.as_deref()?, line));
            if let Some(spot) = spot {
                let id = pdf.entity_id();
                // When the PDF is in the same group as the text, it is only visible after switching to it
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

    fn toggle_pdf_dark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(&[Key::PdfDark], |s| s.pdf_dark = !s.pdf_dark, window, cx);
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

    /// When to build automatically: on save, and while typing.
    fn build_when(&mut self, saving: bool, typing: bool, window: &mut Window, cx: &mut Context<Self>) {
        // When automatic builds are off, leave the other settings alone
        let keys = if saving { &[Key::AutoBuild, Key::LatexLive, Key::LatexStandby][..] } else { &[Key::AutoBuild] };
        let change = |s: &mut Settings| {
            s.auto_build = saving;
            if saving {
                // Building while typing depends on the standby engine; turning it off does not affect the speedup
                (s.latex_live, s.latex_standby) = (typing, s.latex_standby || typing);
            }
        };
        self.change_settings(keys, change, window, cx);
    }

    fn toggle_auto_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_settings(&[Key::AutoClose], |s| s.auto_close = !s.auto_close, window, cx);
    }

    /// After a tab is dragged to another group, makes it the current tab so that editing can continue.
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
            // The dock is in the middle of switching tabs; wait until it is done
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

    /// Remembers the open project and files, to restore them at the next start.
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

    // ---- Saving ----

    /// Saves a tab; with `save_as`, or if it has no name yet, asks where to save first. Returns whether it was saved.
    pub fn save(&mut self, tab: Entity<Tab>, save_as: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        cx.spawn_in(window, async move |this, cx| {
            // The only possible error is that the window has been closed
            let how = if save_as { Saving::As } else { Saving::Asked };
            Self::save_steps(&this, &tab, how, cx).await.unwrap_or(false)
        })
    }

    /// Auto-saves: only files that have a name, have been modified, and have not been changed on disk by something
    /// else.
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
                // If the file on disk differs from what we last saw, ask first
                let checked = cx.background_spawn({
                    let path = path.clone();
                    async move {
                        match stamp {
                            Some(stamp) => file::changed(&path, &stamp).map(|c| c == Change::Modified),
                            None => path.try_exists(),
                        }
                    }
                });
                // If the check fails, don't block: if something is really wrong, writing the file below will fail and
                // report it too
                if checked.await.unwrap_or(false) {
                    if how == Saving::Auto {
                        // Tell the user and let them decide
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
                        // It was modified again while saving
                        if tab.dirty() {
                            tab.save_later(cx);
                        }
                    });
                    if old.as_ref() != Some(&path) {
                        // The user chose this location, so it stays editable even outside the project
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
                        // Auto-save only saves; PDFs from LaTeX and Quarto are updated by the live build while typing
                        if how == Saving::Auto && (is_tex_source(&path) || this.updates_quarto(&path, cx)) {
                            this.build_after_pause(window, cx);
                        } else {
                            this.hurry_saved(&path, cx);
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

    /// Asks where to save. The system dialog confirms overwriting an existing file.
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
        // If two tabs write the same file, the later save overwrites the earlier one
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

    /// Checks whether open files have been changed by other programs. `tell` is whether to tell the user after
    /// reloading.
    fn check_disk(&mut self, tell: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A `.venv` may have just been created, or `.overglyph.toml` changed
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
                    // A file read halfway through being written may not be text; look again next time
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
                    // It was saved during the check, so the result is out of date
                    if current != Some(stamp) || saving || !this.tabs.contains(&tab) {
                        continue;
                    }
                    let locked = tab.read(cx).locked();
                    let msg = match loaded {
                        // It is only a reference; we don't need to save it back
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

    // ---- Closing ----

    /// Closes some tabs, asking first if any are unsaved. Returns whether all were closed.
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
            // Show the tab revealed in the same group next; if that group is gone, look at other groups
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

    /// The user wants to close the window: let it close if nothing is unsaved, otherwise ask first and close it
    /// ourselves afterwards.
    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.tabs.iter().any(|tab| tab.read(cx).dirty()) {
            // A detached window may have just been moved
            self.remember(window, cx);
            return true;
        }
        self.close_window(window, cx).detach();
        false
    }

    /// Closes the window after dealing with unsaved content. Returns whether it was closed.
    pub fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        // Only deal with the unsaved ones: the other tabs stay, to be reopened at the next start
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

    // ---- Commands ----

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

    /// After the closing brace of `\begin{…}` is typed, adds `\end` and leaves the cursor in between. The editor may
    /// have already added the brace, so that typing it only moves past it; that is why we look at the key press and not
    /// at whether the text changed.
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

    /// Rebuilds the menus and brings all windows up to date.
    fn refresh_menus(&self, cx: &mut Context<Self>) {
        set_menus(cx);
        // We can't update ourselves again during an update, so wait until this step is done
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

    /// How far the build has got and how many problems there are. Clicking stops a running build; afterwards, clicking
    /// shows the problems.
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

    /// How long it took, why it was a full build, and how many problems there are.
    fn build_label(&self, plain: &str, cx: &App) -> String {
        let label = self.spent.as_ref().map_or_else(|| plain.to_owned(), Spent::label);
        let problems = self.problems.read(cx);
        let counts = [(Level::Error, "✕"), (Level::Warning, "⚠")].map(|(level, sign)| (problems.count(level), sign));
        counts.iter().filter(|(n, _)| *n > 0).fold(label, |l, (n, sign)| format!("{l}  {sign} {n}"))
    }

    /// What the status bar says when there is no live build while typing. For tests.
    pub fn live_note(&self) -> Option<String> {
        self.blocked.as_ref().map(build::Blocked::label)
    }

    /// What the status bar says about the build: the result, and the note about unfinished text. For tests.
    pub fn build_notes(&self, cx: &App) -> (String, Option<String>) {
        let held = self.held.as_ref().filter(|held| !self.is_writing_at(held, cx));
        (self.build_label("", cx), held.map(held_label))
    }

    /// Whether the cursor is still in the unfinished passage, in which case no note is shown.
    fn is_writing_at(&self, held: &overglyph_tex::quicktex::Held, cx: &App) -> bool {
        let Some(tab) = self.active.as_ref().map(|tab| tab.read(cx)) else { return false };
        if tab.path.as_ref() != Some(&held.file) {
            return false;
        }
        let editor = tab.editor.read(cx);
        let (text, cursor) = (editor.text(), editor.cursor_position().line as usize);
        let (first, last) = (cursor.min(held.line - 1), cursor.max(held.line - 1));
        if self.is_wrong_picture() {
            return first == last;
        }
        // If it is too far away, there is no need to check line by line
        last - first < 200 && (first..=last).all(|line| !text.slice_line(line).to_string().trim().is_empty())
    }

    /// The project type in the bottom right corner; click it to change it.
    fn kind_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (chosen, detected, this) = (self.kind, self.detected, cx.weak_entity());
        let (latex, engine) = (self.kind() == Kind::Latex, self.engine);
        let label = fill(t(Msg::ProjectLabel), &[("kind", &kind_name(self.kind()))]);
        // If the chosen file has been deleted, treat it as not chosen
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
                // Clicking the one already selected goes back to the default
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
        // Columns are counted in characters: one Chinese character is one column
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

/// Where the text is unfinished.
fn held_label(held: &overglyph_tex::quicktex::Held) -> String {
    match &held.open {
        Some(what) => fill(t(Msg::StatusOpen), &[("line", &held.line), ("what", what)]),
        None => fill(t(Msg::StatusHeld), &[("line", &held.line)]),
    }
}

impl Spent {
    /// What to write in the status bar.
    fn label(&self) -> String {
        use overglyph_tex::quicktex::Why;
        let time = self.time.as_secs_f64();
        let what = match () {
            _ if self.old => Msg::StatusBuildFailed,
            _ if !self.saved => Msg::StatusUpdated,
            // The live build had already typeset it, so its result was used directly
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

/// Whether changing this file means LaTeX should build again.
fn is_tex_source(path: &Path) -> bool {
    has_extension(path, &["tex", "ltx", "bib", "sty", "cls", "tikz", "def", "bst"])
}

/// What the user is asked to choose.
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

/// If the file is open in another window, which window and which tab.
fn other_window(path: &Path, window: &Window, cx: &App) -> Option<(AnyWindowHandle, Entity<Workspace>, Entity<Tab>)> {
    cx.global::<Session>().windows.iter().filter(|(handle, _)| *handle != window.window_handle()).find_map(
        |(handle, workspace)| {
            let workspace = workspace.upgrade()?;
            // Read-only ones don't count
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
    /// The window is closed; don't let the build keep running in the background.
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
