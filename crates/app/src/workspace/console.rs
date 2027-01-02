//! Terminals: opens R, Python and the command line, and sends code from the text to run there.

use gpui_kit::component::IconName;
use overglyph_core::language::Language;
use overglyph_core::run::{self, Extent};
use overglyph_terminal::program::{Kind, Program};

use super::*;
use crate::console::ConsoleEvent;

/// The console for code in this language.
fn console_for(language: Language) -> Kind {
    if language == Language::R { Kind::R } else { Kind::Python }
}

/// Which one to open.
#[derive(Clone)]
enum Which {
    /// The first one of this kind.
    Kind(Kind),
    /// The one the user chose in the menu.
    Program(Program),
}

/// The plus button after the bottom tabs: lists the programs installed on this machine.
pub(super) fn put_button(dock: &Entity<Dock>, cx: &mut Context<Workspace>) {
    let this = cx.weak_entity();
    dock.update(cx, |dock, _| {
        dock.set_bottom_button(move |_, _| {
            let this = this.clone();
            let button = Button::new("new-terminal").ghost().xsmall().icon(IconName::Plus).tooltip(t(Msg::TerminalNew));
            let button = button.dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, cx| {
                let programs = this.read_with(cx, |this, _| this.found.programs.clone()).unwrap_or_default();
                let mut last = None;
                programs.into_iter().fold(menu, |menu, program| {
                    let shell = program.kind == Kind::Shell;
                    let menu = if last.replace(shell) == Some(!shell) { menu.separator() } else { menu };
                    let this = this.clone();
                    menu.item(PopupMenuItem::new(program.name.clone()).on_click(move |_, window, cx| {
                        let which = Which::Program(program.clone());
                        let _ = this.update(cx, |this, cx| this.open_console(which, None, window, cx));
                    }))
                })
            });
            button.into_any_element()
        });
    });
}

impl Workspace {
    /// The open terminals, most recently used last.
    pub fn consoles(&self) -> &[Entity<Console>] {
        &self.consoles
    }

    /// The folder terminals are opened in.
    pub(super) fn console_folder(&self, cx: &App) -> Option<PathBuf> {
        let beside = || self.active.as_ref()?.read(cx).path.as_deref()?.parent().map(Path::to_owned);
        self.root(cx).map(Path::to_owned).or_else(beside)
    }

    pub(super) fn new_console(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.open_console(Which::Kind(kind), None, window, cx);
    }

    /// Opens a terminal. If `code` is given, it runs right away and the focus stays in the text.
    fn open_console(&mut self, which: Which, code: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let kind = match &which {
            Which::Kind(kind) => *kind,
            Which::Program(program) => program.kind,
        };
        let writing = code.is_some();
        if writing {
            if let Some((_, waiting)) = self.opening.iter_mut().find(|(other, _)| *other == kind) {
                return waiting.extend(code);
            }
            self.opening.push((kind, code.into_iter().collect()));
        }
        let folder = self.console_folder(cx);
        let root = self.root(cx).map(Path::to_owned);
        cx.spawn_in(window, async move |this, cx| {
            // A console runs things like .Rprofile from the folder when it starts
            let trusted = match &folder {
                Some(folder) => Self::ask_trust(&this, folder, root, true, cx).await.unwrap_or(false),
                None => true,
            };
            if trusted {
                // Use what was found earlier for now and search again after opening; if it changed, the terminal will
                // say so itself
                let known = this.read_with(cx, |this, cx| this.known(kind, cx)).ok().flatten();
                let known = match known {
                    // A newly created `.venv` should be used right away
                    Some((environment, path)) => {
                        let right = move || path.is_file() && (kind == Kind::Shell || environment.still_right());
                        cx.background_spawn(async move { right() }).await
                    }
                    None => false,
                };
                if !known {
                    let _ = Self::look_again(&this, cx).await;
                } else {
                    let _ = this.update_in(cx, |this, window, cx| this.find_programs(window, cx));
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let at = this.opening.iter().position(|(other, _)| writing && *other == kind);
                let code = at.map(|at| this.opening.remove(at).1).unwrap_or_default();
                if !trusted {
                    return;
                }
                let found = match which {
                    Which::Program(program) => Some(program),
                    Which::Kind(kind) => this.found.programs.iter().find(|program| program.kind == kind).cloned(),
                };
                let Some(program) = found else {
                    let text = match kind {
                        Kind::R => Msg::TerminalNoR,
                        Kind::Python => Msg::TerminalNoPython,
                        Kind::Shell => Msg::TerminalNoShell,
                    };
                    return this.notify_user(NotificationType::Error, t(text).to_owned(), window, cx);
                };
                let folder = folder.or_else(std::env::home_dir).unwrap_or_default();
                let console = this.add_console(program, folder, window, cx);
                for code in &code {
                    console.update(cx, |console, cx| console.run(code, cx));
                }
                this.reveal_console(&console, !writing, window, cx);
            });
        })
        .detach();
    }

    /// What has already been found for this folder: the environment, and the program to start.
    fn known(&self, kind: Kind, cx: &App) -> Option<(overglyph_terminal::environment::Environment, PathBuf)> {
        let environment = &self.found.environment;
        let program = self.found.programs.iter().find(|program| program.kind == kind)?;
        (environment.folder == self.console_folder(cx)).then(|| (environment.clone(), program.path.clone()))
    }

    pub(super) fn add_console(
        &mut self,
        program: Program,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Console> {
        let console = cx.new(|cx| Console::new(program, folder, window, cx));
        self._subscriptions.push(cx.subscribe_in(&console, window, |this, console, event, window, cx| match event {
            ConsoleEvent::Focused => this.used(console),
            ConsoleEvent::Plotted(plots) => this.show_plots(console.entity_id(), plots.clone(), window, cx),
            ConsoleEvent::Done => {
                let focused = console.focus_handle(cx).is_focused(window);
                this.dock.update(cx, |dock, cx| dock.remove(console.entity_id(), cx));
                this.consoles.retain(|other| other != console);
                if focused {
                    this.leave_console(window, cx);
                }
                this.console_done(console.entity_id(), window, cx);
            }
            ConsoleEvent::Closed => {
                this.consoles.retain(|other| other != console);
                this.leave_console(window, cx);
            }
        }));
        self.consoles.push(console.clone());
        self.dock.update(cx, |dock, cx| dock.add(&console, None, cx));
        console
    }

    fn used(&mut self, console: &Entity<Console>) {
        if let Some(at) = self.consoles.iter().position(|other| other == console) {
            let console = self.consoles.remove(at);
            self.consoles.push(console);
        }
    }

    /// A terminal is gone: if there are no others, folds the bottom area and returns to the text.
    fn leave_console(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.consoles.is_empty() && self.problems.read(cx).items().is_empty() {
            self.dock.update(cx, |dock, cx| dock.set_open(Edge::Bottom, false, cx));
        }
        self.back_to_writing(window, cx);
    }

    fn back_to_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active.clone() {
            Some(tab) => self.show(&tab, window, cx),
            None => self.focus.focus(window, cx),
        }
    }

    pub(super) fn reveal_console(
        &mut self,
        console: &Entity<Console>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.used(console);
        let id = console.entity_id();
        self.dock.update(cx, |dock, cx| {
            dock.set_open(Edge::Bottom, true, cx);
            if focus { dock.focus(id, window, cx) } else { dock.select(id, cx) }
        });
    }

    /// Folds the terminal and returns to the text if it is in use; otherwise switches to a terminal, opening a suitable
    /// one if there is none.
    pub(super) fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(console) = self.consoles.last().cloned() else {
            let likely = self.active.as_ref().and_then(|tab| {
                let tab = tab.read(cx);
                run::likely(&tab.text(cx).to_string(), tab.language).map(console_for)
            });
            return self.new_console(likely.unwrap_or(Kind::Shell), window, cx);
        };
        if console.focus_handle(cx).is_focused(window) {
            self.dock.update(cx, |dock, cx| dock.set_open(Edge::Bottom, false, cx));
            self.back_to_writing(window, cx);
        } else {
            self.reveal_console(&console, true, window, cx);
        }
    }

    /// Sends code from the text to the console and moves the cursor to the next statement.
    pub(super) fn run_code(&mut self, extent: Extent, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.active.as_ref().and_then(|tab| {
            let (language, editor) = (tab.read(cx).language, tab.read(cx).editor.read(cx));
            let text = editor.text();
            let code = run::code(&text.to_string(), editor.selected_range(), language, extent)?;
            let next = code.next.map(|next| text.offset_to_position(next).line as usize);
            Some((tab.clone(), code, next))
        });
        let Some((tab, code, next)) = found else {
            return self.notify_user(NotificationType::Info, t(Msg::TerminalNoCode).to_owned(), window, cx);
        };
        if let Some(line) = next {
            self.put_cursor(&tab, line, window, cx);
        }
        let (kind, folder) = (console_for(code.language), self.console_folder(cx));
        let fits = |console: &&Entity<Console>| {
            let console = console.read(cx);
            console.kind() == kind && folder.as_deref().is_none_or(|f| f == console.folder())
        };
        let mut fitting = self.consoles.iter().rev().filter(fits);
        let found = fitting.clone().find(|console| console.read(cx).alive()).or_else(|| fitting.next()).cloned();
        match found {
            Some(console) => {
                console.update(cx, |console, cx| console.run(&code.text, cx));
                self.reveal_console(&console, false, window, cx);
            }
            None => self.open_console(Which::Kind(kind), Some(code.text), window, cx),
        }
    }
}
