//! "Check tools": where the external programs are, which versions they have, and which ones this project really uses.
//! What is found is recorded and used everywhere from then on.

use std::collections::BTreeMap;
use std::time::Instant;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::setting::{SettingGroup, SettingItem};
use host::tools::{self, STATE, Spot, Tool, Tools};
use overglyph_terminal::program::Kind;
use overglyph_terminal::tools as finder;

use super::*;

/// The part of the settings page about the installed programs.
pub struct ToolsView {
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    /// Searching now.
    checking: bool,
    /// How long the last search took.
    took: Option<Duration>,
    /// Everything that is installed.
    installed: BTreeMap<Tool, Vec<PathBuf>>,
    versions: BTreeMap<PathBuf, String>,
    work: Task<()>,
}

impl ToolsView {
    pub(super) fn new(workspace: WeakEntity<Workspace>, window: AnyWindowHandle, cx: &mut Context<Self>) -> ToolsView {
        let (installed, versions, work) = (BTreeMap::new(), BTreeMap::new(), Task::ready(()));
        let mut view = ToolsView { workspace, window, checking: false, took: None, installed, versions, work };
        // The versions have not been asked for yet, or this is the first time it is opened
        if tools::known().0.values().any(|spot| spot.version.is_empty()) {
            view.check(cx);
        } else {
            // Only looks at files. Asking for versions means running all of them, so that waits for the button
            let work = cx.background_spawn(async { finder::installed(&tools::known()) });
            view.work = cx.spawn(async move |this, cx| {
                let installed = work.await;
                let _ = this.update(cx, |this, cx| {
                    this.installed = installed;
                    cx.notify();
                });
            });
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
        let work = cx.background_spawn(async {
            let installed = finder::installed(&tools::known());
            let versions = finder::versions_of(&installed);
            (finder::check(&tools::known()), installed, versions)
        });
        self.work = cx.spawn(async move |this, cx| {
            let (found, installed, versions) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                (this.installed, this.versions) = (installed, versions);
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
            Self::try_path(&this, tool, path, cx).await;
        });
    }

    /// One from the list.
    fn pick(&mut self, tool: Tool, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.work = cx.spawn_in(window, async move |this, cx| Self::try_path(&this, tool, path, cx).await);
    }

    async fn try_path(this: &WeakEntity<Self>, tool: Tool, path: PathBuf, cx: &mut AsyncWindowContext) {
        let spot = cx.background_spawn(async move { finder::choose(tool, &path) }).await;
        let _ = this.update_in(cx, |this, window, cx| match spot {
            Some(spot) => this.chosen(tool, spot, window, cx),
            None => {
                let text = fill(t(Msg::ToolsNotOne), &[("name", &tool.label())]);
                window.push_notification(Notification::new().message(text).with_type(NotificationType::Error), cx);
            }
        });
    }

    /// Back to finding it automatically.
    fn automatic(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        self.use_tools(finder::forget(&tools::known(), tool), cx);
        self.drop_setting(tool, window, cx);
    }

    /// The user chose one.
    pub fn chosen(&mut self, tool: Tool, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        let mut known = tools::known();
        known.0.insert(tool, spot);
        self.use_tools(known, cx);
        self.drop_setting(tool, window, cx);
    }

    /// The one in the settings has priority; unless it is removed, choosing one here has no effect.
    fn drop_setting(&self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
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

    fn row(&self, tool: Tool, this: &Entity<Self>, cx: &App) -> Div {
        let wanted = &cx.global::<Session>().settings().python;
        let known = tools::known();
        let spot = known.0.get(&tool);
        let (path, mut version) = match spot {
            Some(spot) => (Some(spot.path.display().to_string()), spot.version.clone()),
            None => (None, String::new()),
        };
        let chosen = spot.is_some_and(|spot| spot.chosen);
        if chosen {
            version = [version.as_str(), t(Msg::ToolsChosen)].join(" · ");
        }
        let in_settings = tool == Tool::Python && !wanted.is_empty();
        if in_settings {
            version = [version, fill(t(Msg::ToolsInSettings), &[("name", wanted)])].join(" · ");
        }
        let used = spot.filter(|_| chosen).map(|spot| spot.path.clone());
        let mut choices: Vec<_> = self.installed.get(&tool).cloned().unwrap_or_default();
        if let Some(used) = used.as_ref().filter(|used| !choices.contains(used)) {
            choices.push(used.clone());
        }
        let choices: Vec<_> = choices
            .into_iter()
            .map(|path| {
                let version = self.versions.get(&path).filter(|version| !version.is_empty());
                (version.map_or_else(|| path.display().to_string(), |v| format!("{v} — {}", path.display())), path)
            })
            .collect();
        let this = this.downgrade();
        let choose = Button::new(tool.name())
            .outline()
            .xsmall()
            .label(t(if chosen || in_settings { Msg::ToolsManual } else { Msg::ToolsAutomatic }))
            .dropdown_caret(true);
        let choose = choose.dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let act = |act: fn(&mut Self, Tool, Option<PathBuf>, &mut Window, &mut Context<Self>),
                       path: Option<PathBuf>| {
                let this = this.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| act(this, tool, path.clone(), window, cx));
                }
            };
            let auto = PopupMenuItem::new(t(Msg::ToolsAutomatic)).checked(!chosen && !in_settings);
            let menu =
                menu.item(auto.on_click(act(|this, tool, _, window, cx| this.automatic(tool, window, cx), None)));
            let menu = choices.iter().fold(menu.separator(), |menu, (name, path)| {
                let item = PopupMenuItem::new(name.clone()).checked(used.as_ref() == Some(path) && !in_settings);
                let pick = act(
                    |this, tool, path, window, cx| this.pick(tool, path.unwrap_or_default(), window, cx),
                    Some(path.clone()),
                );
                menu.item(item.on_click(pick))
            });
            let other = act(|this, tool, _, window, cx| this.choose(tool, window, cx), None);
            menu.separator().item(PopupMenuItem::new(t(Msg::ToolsOther)).on_click(other))
        });
        Self::line(tool.label().into(), path, version, cx).child(choose)
    }

    /// Everything as one group of the settings page.
    pub(super) fn group(this: &Entity<Self>, _: &App) -> SettingGroup {
        let view = this.clone();
        let names = Tool::ALL.iter().flat_map(|tool| [tool.label(), tool.name()]);
        SettingGroup::new().item(SettingItem::render(move |_, _, cx| view.read(cx).rows(&view, cx)).keywords(names))
    }

    fn rows(&self, this: &Entity<Self>, cx: &App) -> Div {
        let rows = Tool::ALL.into_iter().map(|tool| self.row(tool, this, cx));
        let mut here = vec![];
        if let Some(workspace) = self.workspace.upgrade() {
            let workspace = workspace.read(cx);
            let programs = workspace.programs().iter().filter(|program| program.kind != Kind::Shell);
            if workspace.root(cx).is_some() {
                here.extend(programs.map(|program| (program.name.clone(), program.path.display().to_string())));
            }
        }
        let title = |msg| div().pt_2().text_sm().font_weight(FontWeight::SEMIBOLD).child(t(msg));
        let project = (!here.is_empty()).then(|| {
            let line = |(name, path): (String, String)| Self::line(name.into(), Some(path), String::new(), cx);
            v_flex().gap_2().child(title(Msg::ToolsProject)).children(here.into_iter().map(line))
        });
        let note = match self.took {
            _ if self.checking => t(Msg::ToolsChecking).to_owned(),
            Some(took) => fill(t(Msg::ToolsTook), &[("n", &format!("{:.1}", took.as_secs_f64()))]),
            None => t(Msg::ToolsList).to_owned(),
        };
        let again = Button::new("check-again").small().label(t(Msg::ToolsAgain)).disabled(self.checking);
        let this = this.downgrade();
        let again = again.on_click(move |_, _, cx| {
            let _ = this.update(cx, |this, cx| this.check(cx));
        });
        let note = div().flex_1().min_w_0().text_xs().text_color(cx.theme().muted_foreground).child(note);
        let top = h_flex().pb_2().gap_3().child(again).child(note);
        v_flex().w_full().gap_2().child(top).children(rows).children(project)
    }
}

impl Workspace {
    /// Records what was found, to use it directly at the next start.
    pub(super) fn keep_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = tools::known().to_json();
        if cx.global::<Session>().get(STATE) != Some(&now) {
            let result = cx.global_mut::<Session>().set(STATE, now);
            self.report_state(result, window, cx);
        }
    }
}
