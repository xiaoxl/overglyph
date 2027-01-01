//! "Check tools": where the external programs are, which versions they have, and which ones this project really uses.
//! What is found is recorded and used everywhere from then on.

use std::time::Instant;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::dialog::DialogId;
use host::tools::{self, Spot, Tool, Tools};
use overglyph_terminal::program::Kind;
use overglyph_terminal::tools as finder;

use super::*;

/// The key it is recorded under in the state file.
pub(crate) const STATE: &str = "tools";

/// The content of the window.
pub struct ToolsView {
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    /// Searching now.
    checking: bool,
    /// How long the last search took.
    took: Option<Duration>,
    work: Task<()>,
}

fn label(tool: Tool) -> &'static str {
    match tool {
        Tool::Python => "Python",
        Tool::R => "R",
        Tool::Latexmk => "LaTeX",
        Tool::Q2 => "Quarto 2 (q2)",
        Tool::Quarto => "Quarto 1",
        Tool::Git => "Git",
    }
}

impl ToolsView {
    fn new(workspace: WeakEntity<Workspace>, window: AnyWindowHandle, cx: &mut Context<Self>) -> ToolsView {
        let mut view = ToolsView { workspace, window, checking: false, took: None, work: Task::ready(()) };
        // The versions have not been asked for yet, or this is the first time it is opened
        if tools::known().0.values().any(|spot| spot.version.is_empty()) {
            view.check(cx);
        }
        view
    }

    /// Whether it is searching now.
    pub fn checking(&self) -> bool {
        self.checking
    }

    /// Searches for everything again.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        self.checking = true;
        cx.notify();
        let begun = Instant::now();
        let work = cx.background_spawn(async { finder::check(&tools::known()) });
        self.work = cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                this.took = Some(begun.elapsed());
                this.use_tools(found, cx);
            });
        });
    }

    /// Uses these from now on.
    fn use_tools(&mut self, found: Tools, cx: &mut Context<Self>) {
        tools::remember(found);
        cx.notify();
        let (workspace, window) = (self.workspace.clone(), self.window);
        // Wait until this window's update is done before changing anything else
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| this.find_programs(window, cx));
            });
        });
    }

    fn choose(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: None };
        let answer = cx.prompt_for_paths(options);
        self.work = cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let path = match answer {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(e)) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        let _ = this.workspace.update(cx, |w, cx| w.dialog_failed(&e, window, cx));
                    });
                    None
                }
                _ => None,
            };
            let Some(path) = path else { return };
            let spot = cx.background_spawn(async move { finder::choose(tool, &path) }).await;
            let _ = this.update_in(cx, |this, window, cx| match spot {
                Some(spot) => this.chosen(tool, spot, window, cx),
                None => {
                    let text = fill(t(Msg::ToolsNotOne), &[("name", &label(tool))]);
                    window.push_notification(Notification::new().message(text).with_type(NotificationType::Error), cx);
                }
            });
        });
    }

    /// The user chose one.
    pub fn chosen(&mut self, tool: Tool, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        let mut known = tools::known();
        known.0.insert(tool, spot);
        self.use_tools(known, cx);
        // The one in the settings has priority; unless it is removed, choosing one here has no effect
        if tool == Tool::Python && !cx.global::<Session>().settings().python.is_empty() {
            let workspace = self.workspace.clone();
            window.defer(cx, move |window, cx| {
                let clear = |settings: &mut Settings| settings.python.clear();
                let _ = workspace.update(cx, |this, cx| this.change_settings(&[Key::Python], clear, window, cx));
            });
        }
    }

    fn line(name: SharedString, path: Option<String>, version: String, cx: &App) -> Div {
        let muted = cx.theme().muted_foreground;
        let found = path.is_some();
        let path = path.unwrap_or_else(|| t(Msg::ToolsMissing).to_owned());
        h_flex()
            .gap_3()
            .items_start()
            .child(div().w(px(112.)).flex_none().child(name))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().when(!found, |path| path.text_color(muted)).child(path))
                    .when(!version.is_empty(), |line| line.child(div().text_xs().text_color(muted).child(version))),
            )
            .text_sm()
    }

    fn row(&self, tool: Tool, spot: Option<&Spot>, cx: &mut Context<Self>) -> Div {
        let wanted = &cx.global::<Session>().settings().python;
        let (path, mut version) = match spot {
            Some(spot) => (Some(spot.path.display().to_string()), spot.version.clone()),
            None => (None, String::new()),
        };
        if spot.is_some_and(|spot| spot.chosen) {
            version = [version.as_str(), t(Msg::ToolsChosen)].join(" · ");
        }
        if tool == Tool::Python && !wanted.is_empty() {
            version = [version, fill(t(Msg::ToolsInSettings), &[("name", wanted)])].join(" · ");
        }
        let choose = Button::new(tool.name()).ghost().xsmall().label(t(Msg::ToolsChoose));
        Self::line(label(tool).into(), path, version, cx)
            .child(choose.on_click(cx.listener(move |this, _, window, cx| this.choose(tool, window, cx))))
    }
}

impl Render for ToolsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let known = tools::known();
        let mut rows: Vec<Div> = Tool::ALL.into_iter().map(|tool| self.row(tool, known.0.get(&tool), cx)).collect();
        let (mut here, mut shells) = (vec![], vec![]);
        if let Some(workspace) = self.workspace.upgrade() {
            let workspace = workspace.read(cx);
            for program in workspace.programs() {
                let list = if program.kind == Kind::Shell { &mut shells } else { &mut here };
                list.push((program.name.clone(), program.path.display().to_string()));
            }
            if workspace.root(cx).is_none() {
                here.clear();
            }
        }
        let shell = |(name, path): (String, String)| Self::line(name.into(), Some(path), String::new(), cx);
        rows.extend(shells.into_iter().map(shell));
        let title = |msg| div().pt_2().text_sm().font_weight(FontWeight::SEMIBOLD).child(t(msg));
        let project = (!here.is_empty()).then(|| {
            let line = |(name, path): (String, String)| Self::line(name.into(), Some(path), String::new(), cx);
            v_flex().gap_2().child(title(Msg::ToolsProject)).children(here.into_iter().map(line))
        });
        let note = match self.took {
            _ if self.checking => t(Msg::ToolsChecking).to_owned(),
            Some(took) => fill(t(Msg::ToolsTook), &[("n", &format!("{:.1}", took.as_secs_f64()))]),
            None => t(Msg::ToolsNote).to_owned(),
        };
        let again = Button::new("check-again").small().label(t(Msg::ToolsAgain)).disabled(self.checking);
        v_flex().gap_2().children(rows).children(project).child(
            h_flex()
                .pt_2()
                .gap_3()
                .child(again.on_click(cx.listener(|this, _, _, cx| this.check(cx))))
                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(note)),
        )
    }
}

impl Workspace {
    /// Opens "Check tools".
    pub fn check_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) -> (DialogId, Entity<ToolsView>) {
        let (workspace, handle) = (cx.weak_entity(), window.window_handle());
        let view = cx.new(|cx| ToolsView::new(workspace, handle, cx));
        let shown = view.clone();
        let id = window.open_dialog(cx, move |dialog, _, _| {
            dialog.w(px(680.)).title(t(Msg::CommandCheckTools).trim_end_matches('…')).child(shown.clone())
        });
        (id, view)
    }

    /// Records what was found, to use it directly at the next start.
    pub(super) fn keep_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = tools::known().to_json();
        if cx.global::<Session>().get(STATE) != Some(&now) {
            let result = cx.global_mut::<Session>().set(STATE, now);
            self.report_state(result, window, cx);
        }
    }
}
