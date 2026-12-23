//! 项目用哪一套 Python 和 R：右下角的选择，以及让终端和 Quarto 都用它。

use overglyph_core::config::{self, Config};
use overglyph_core::language::Language;
use overglyph_quarto::{Vars, preview};
use overglyph_terminal::environment::{self, Chosen, Environment, Python, Sort};
use overglyph_terminal::program::{self, Program, Wanted};

use super::*;

/// 环境不对的提示，新的换掉旧的。
struct EnvironmentNote;

/// 找到的结果。
#[derive(Default)]
pub(super) struct Found {
    pub(super) environment: Environment,
    /// 能在终端里用的程序。
    pub(super) programs: Vec<Program>,
    /// 用户为这个项目选的。
    config: Config,
    /// `.overglyph.toml` 读不了的原因。
    bad: Option<String>,
    /// 可以选的。
    pythons: Vec<Python>,
    r_versions: Vec<String>,
}

impl Workspace {
    fn look_for_programs(&self, cx: &App) -> Task<Found> {
        let settings = cx.global::<Session>().settings();
        let wanted = Wanted { r: settings.r.clone(), python: settings.python.clone() };
        let folder = self.console_folder(cx);
        cx.background_spawn(async move {
            // 记下的都还在时，这里只看一眼
            let known = host::tools::known();
            let tools = overglyph_terminal::tools::refresh(&known);
            if tools != known {
                host::tools::remember(tools);
            }
            let folder = folder.as_deref();
            let (config, bad) = match folder.map_or(Ok(Config::default()), config::read) {
                Ok(config) => (config, None),
                Err(e) => (Config::default(), Some(e.to_string())),
            };
            let chosen = Chosen { python: config.python.clone(), r: config.r.clone() };
            let environment = Environment::find(folder, &chosen, &wanted);
            let programs = program::find(&environment, &wanted);
            let (pythons, r_versions) = (environment::choices(folder), environment::r_versions());
            Found { environment, programs, config, bad, pythons, r_versions }
        })
    }

    /// 重新找一次，变了就让打开着的终端和实时预览跟上。
    pub(super) fn find_programs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = cx.spawn_in(window, async move |this, cx| drop(Self::look_again(&this, cx).await));
    }

    /// 和 [`find_programs`](Self::find_programs) 一样，等到找完。
    pub(super) async fn look_again(this: &WeakEntity<Self>, cx: &mut AsyncWindowContext) -> Result<()> {
        let found = this.update(cx, |this, cx| this.look_for_programs(cx))?.await;
        this.update_in(cx, |this, window, cx| this.found_programs(found, window, cx))
    }

    fn found_programs(&mut self, found: Found, window: &mut Window, cx: &mut Context<Self>) {
        let same_folder = self.found.environment.folder == found.environment.folder;
        let changed = self.found.environment.vars != found.environment.vars;
        self.found = found;
        self.keep_tools(window, cx);
        cx.notify();
        if !changed || !same_folder {
            return;
        }
        for console in &self.consoles {
            let now = console.read(cx);
            // 别的文件夹里的，不归这个项目管
            if Some(now.folder()) == self.found.environment.folder.as_deref()
                && self.installing != Some(console.entity_id())
            {
                console.update(cx, |console, cx| console.offer(&self.found.programs, cx));
            }
        }
        self.restart_live(window, cx);
    }

    /// 启动 Quarto 渲染 `input` 时要设置的环境变量。
    pub(super) fn quarto_vars(&self, input: &Path) -> Vars {
        let beside = || if input.is_dir() { Some(input) } else { input.parent() }.map(Path::to_owned);
        // Quarto 在项目的文件夹里启动 R，没有项目时在文档旁边
        let from = preview::project(input).map(|(folder, _)| folder).or_else(beside).unwrap_or_default();
        let data = host::dirs::app_dirs().map_or_else(std::env::temp_dir, |dirs| dirs.data);
        self.found.environment.for_quarto(&from, &data)
    }

    /// 用户指定的环境找不到了，渲染时说一声。
    pub(super) fn explain_missing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.remove_notification::<EnvironmentNote>(cx);
        let text = match (&self.found.bad, self.found.environment.missing.first()) {
            (Some(e), _) => fill(t(Msg::EnvironmentBadFile), &[("name", &config::NAME), ("error", e)]),
            (None, Some(name)) => fill(t(Msg::EnvironmentMissing), &[("name", name)]),
            (None, None) => return,
        };
        let note = Notification::new().id::<EnvironmentNote>().message(text);
        window.push_notification(note.with_type(NotificationType::Warning), cx);
    }

    /// 文档里的 Python 没有运行，因为没有 Jupyter：问要不要装。
    pub(super) fn offer_jupyter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let install = self.found.environment.install_jupyter();
        let name = self.found.environment.python.as_ref().map_or("Python", |python| &python.name);
        let text = match &install {
            Some(program) => {
                let command = std::iter::once(display_name(&program.path)).chain(program.args.iter().cloned());
                let command = command.collect::<Vec<_>>().join(" ");
                fill(t(Msg::EnvironmentNoJupyter), &[("name", &name), ("command", &command)])
            }
            None => t(Msg::EnvironmentNoJupyterHere).to_owned(),
        };
        let note = Notification::new().id::<EnvironmentNote>().message(text).with_type(NotificationType::Warning);
        let this = cx.weak_entity();
        let note = match install {
            None => note,
            Some(program) => note.action(move |_, _, cx| {
                let (this, program) = (this.clone(), program.clone());
                let install = cx.listener(move |note: &mut Notification, _, window, cx| {
                    note.dismiss(window, cx);
                    let (this, program) = (this.clone(), program.clone());
                    window.defer(cx, move |window, cx| {
                        let _ = this.update(cx, |this, cx| this.install_jupyter(program, window, cx));
                    });
                });
                Button::new("install-jupyter").primary().small().label(t(Msg::EnvironmentInstall)).on_click(install)
            }),
        };
        window.push_notification(note, cx);
    }

    /// 在终端里装，用户看得到经过。
    fn install_jupyter(&mut self, program: Program, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.console_folder(cx) else { return };
        let console = self.add_console(program, folder, window, cx);
        self.installing = Some(console.entity_id());
        self.reveal_console(&console, false, window, cx);
    }

    /// 一个终端里的程序正常结束了；是装 Jupyter 的那个，就再渲染一次。
    pub(super) fn console_done(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if self.installing == Some(id) {
            self.installing = None;
            if self.live.is_some() { self.restart_live(window, cx) } else { self.build(true, window, cx) }
        }
    }

    /// 项目改用这一套；空的是自动。
    fn choose(&mut self, key: config::Key, choice: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx).map(Path::to_owned) else { return };
        if let Err(e) = config::set(&root, key, choice) {
            let text = fill(t(Msg::EnvironmentBadFile), &[("name", &config::NAME), ("error", &e)]);
            return self.notify_user(NotificationType::Error, text, window, cx);
        }
        self.refresh_files(cx);
        // 这个文件可能正打开着；它也会重新找环境
        self.check_disk(false, window, cx);
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: None };
        let answer = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(Ok(Some(paths))) => {
                    let root = this.root(cx).map(Path::to_owned);
                    match paths.first().and_then(|path| environment::picked(path, root.as_deref())) {
                        Some(python) => this.choose(config::Key::Python, &python.choice, window, cx),
                        None => {
                            this.notify_user(NotificationType::Error, t(Msg::EnvironmentNotOne).to_owned(), window, cx)
                        }
                    }
                }
                Ok(Err(e)) => this.dialog_failed(&e, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// 右下角的环境，点开可以改。和现在的项目没有关系时不显示。
    pub(super) fn environment_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let root = self.root(cx)?.to_owned();
        let found = &self.found;
        let Environment { python, renv, missing, .. } = &found.environment;
        let language = self.active.as_ref().map(|tab| tab.read(cx).language);
        let own = python.as_ref().is_some_and(|python| python.sort != Sort::System);
        let wrong = found.bad.is_some() || !missing.is_empty();
        let used = matches!(language, Some(Language::Quarto | Language::Python | Language::R));
        if !(used || own || *renv || wrong || found.config != Config::default()) {
            return None;
        }
        let mut names: Vec<String> = vec![];
        match python {
            _ if found.bad.is_some() => names.push(fill(t(Msg::EnvironmentWrongFile), &[("name", &config::NAME)])),
            Some(python) if own => names.push(python.name.clone()),
            Some(_) => names.push(t(Msg::EnvironmentSystem).to_owned()),
            None => {}
        }
        names.extend(missing.iter().map(|name| fill(t(Msg::EnvironmentLost), &[("name", name)])));
        names.extend(renv.then(|| "renv".to_owned()));
        let r = Some(&found.config.r).filter(|r| !r.is_empty() && !missing.contains(r));
        names.extend(r.map(|r| r_name(r)));
        let label = if names.is_empty() { t(Msg::EnvironmentSystem).to_owned() } else { names.join(" · ") };
        let label = fill(t(Msg::EnvironmentLabel), &[("name", &label)]);

        let (config, mut versions) = (found.config.clone(), found.r_versions.clone());
        let mut pythons: Vec<_> = found.pythons.iter().map(|p| (p.name.clone(), p.choice.clone())).collect();
        if !config.python.is_empty() && !pythons.iter().any(|(_, choice)| *choice == config.python) {
            pythons.push((config.python.clone(), config.python.clone()));
        }
        if !config.r.is_empty() && !versions.contains(&config.r) {
            versions.push(config.r.clone());
        }
        let (file, this) = (Some(root.join(config::NAME)).filter(|path| path.is_file()), cx.weak_entity());
        let button = Button::new("environment").ghost().xsmall().label(label).when(wrong, |button| button.warning());
        Some(button.dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
            let item = |label: String, key: config::Key, choice: &str| {
                let now = if key == config::Key::R { &config.r } else { &config.python };
                let (this, item, choice) = (this.clone(), PopupMenuItem::new(label), choice.to_owned());
                item.checked(*now == choice).on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.choose(key, &choice, window, cx));
                })
            };
            let menu = menu.item(item(t(Msg::EnvironmentAuto).to_owned(), config::Key::Python, "")).separator();
            let menu = pythons
                .iter()
                .take(MAX_MAINS)
                .fold(menu, |menu, (name, choice)| menu.item(item(name.clone(), config::Key::Python, choice)));
            let other = this.clone();
            let menu = menu.item(PopupMenuItem::new(t(Msg::EnvironmentOther)).on_click(move |_, window, cx| {
                let _ = other.update(cx, |this, cx| this.choose_folder(window, cx));
            }));
            // 只装了一个 R 就没有什么可选的
            let menu = if versions.len() > 1 || !config.r.is_empty() {
                let auto = item(t(Msg::EnvironmentAutoR).to_owned(), config::Key::R, "");
                versions.iter().fold(menu.separator().item(auto), |menu, version| {
                    menu.item(item(r_name(version), config::Key::R, version))
                })
            } else {
                menu
            };
            let Some(file) = file.clone() else { return menu };
            let (this, label) = (this.clone(), fill(t(Msg::EnvironmentOpen), &[("name", &config::NAME)]));
            menu.separator().item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.go_to(file.clone(), None, window, cx));
            }))
        }))
    }

    /// 能在终端里用的程序，按这个项目的环境。
    pub fn programs(&self) -> &[Program] {
        &self.found.programs
    }

    /// 这个项目现在用的环境。
    pub fn environment(&self) -> &Environment {
        &self.found.environment
    }
}

/// 版本号前面加上 R；写的是路径或者别的程序就照原样。
fn r_name(choice: &str) -> String {
    if choice.starts_with(|c: char| c.is_ascii_digit()) { format!("R {choice}") } else { choice.to_owned() }
}
