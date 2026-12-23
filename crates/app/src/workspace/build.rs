//! 编译和渲染：LaTeX、Quarto，以及直接显示的网页。

use std::time::Instant;

use overglyph_core::language::Language;
use overglyph_quarto as quarto;
use overglyph_tex::build;
use overglyph_tex::log::Problem;

use super::*;

/// 要做什么。
enum Job {
    Latex,
    /// 渲染这个文件，或者整个项目文件夹。
    Quarto(PathBuf),
    /// 直接显示这个网页。
    Page(PathBuf),
}

/// 做完以后要显示的东西。
struct Built {
    ok: bool,
    result: Option<PathBuf>,
    log: Option<PathBuf>,
    problems: Vec<Problem>,
}

/// 没能开始，或者被取消。
enum Stopped {
    Cancelled,
    Because(String),
}

fn latex(main: &Path, engine: Option<Engine>, usual: Engine, cancel: &Cancel) -> Result<Built, Stopped> {
    let output = build::run(main, target::engine(main, engine, usual), cancel).map_err(|e| match e {
        build::Failure::NoLatexmk => Stopped::Because(t(Msg::NoticeNoLatexmk).to_owned()),
        build::Failure::NoPerl => Stopped::Because(t(Msg::NoticeNoPerl).to_owned()),
        build::Failure::Cancelled => Stopped::Cancelled,
        build::Failure::Io(e) => Stopped::Because(fill(t(Msg::NoticeBuildError), &[("error", &e)])),
    })?;
    Ok(Built { ok: output.ok, result: output.pdf, log: output.log, problems: output.problems })
}

fn render(input: &Path, cancel: &Cancel) -> Result<Built, Stopped> {
    let output = quarto::run(input, true, cancel).map_err(|e| match e {
        quarto::Failure::NoQuarto => Stopped::Because(t(Msg::NoticeNoQuarto).to_owned()),
        quarto::Failure::Cancelled => Stopped::Cancelled,
        quarto::Failure::Io(e) => Stopped::Because(fill(t(Msg::NoticeBuildError), &[("error", &e)])),
    })?;
    Ok(Built { ok: output.ok, result: output.result, log: None, problems: output.problems })
}

/// 渲染比这个快，保存时就自动再跑一遍文档里的代码。
const QUICK: Duration = Duration::from_secs(5);

impl Workspace {
    /// 按正在写的文件和项目类型决定做什么。
    fn job(&self, cx: &App) -> Option<Job> {
        let tab = self.active.as_ref().map(|tab| tab.read(cx)).filter(|tab| !tab.reference);
        let path = tab.and_then(|tab| tab.path.clone());
        let language = tab.filter(|_| path.is_some()).map(|tab| tab.language);
        let in_quarto = self.kind() == Kind::Quarto;
        Some(match (language, path) {
            (Some(Language::Quarto), Some(path)) => Job::Quarto(path),
            (Some(Language::Markdown), Some(path))
                if in_quarto && self.root(cx).is_some_and(|root| project::contains(root, &path)) =>
            {
                Job::Quarto(path)
            }
            (Some(Language::Html), Some(path)) => Job::Page(path),
            (_, path) if self.kind() == Kind::Latex || path.as_deref().is_some_and(is_tex_source) => Job::Latex,
            _ if in_quarto => Job::Quarto(self.root(cx)?.to_owned()),
            _ => return None,
        })
    }

    /// 保存这个文件以后要不要自动编译。
    pub(super) fn builds_on_save(&self, path: &Path) -> bool {
        is_tex_source(path) || has_extension(path, &["qmd"]) || self.rendered.as_deref() == Some(path)
    }

    /// 编译或渲染。`asked`：是用户点的，不是保存引起的。
    pub fn build(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.job(cx) else {
            // 普通的 Markdown 不用渲染，打开预览就行
            let markdown = self.active.as_ref().is_some_and(|tab| tab.read(cx).language == Language::Markdown);
            if asked && markdown {
                if self.markdown.is_none() {
                    self.toggle_markdown(window, cx);
                }
            } else if asked {
                self.notify_user(NotificationType::Info, t(Msg::NoticeNoMain).to_owned(), window, cx);
            }
            return;
        };
        if !asked && self.build == BuildState::Running {
            // 不打断：一直写的话，长的文档就永远编译不完
            self.build_again = true;
            return;
        }
        self.build_again = false;
        // 代码可能要跑很久：用户渲染过一次，而且很快，保存时才再跑
        let has_code = |tab: &Entity<Tab>| {
            let text = tab.read(cx).text(cx).to_string();
            text.lines().any(|line| line.trim_start().starts_with("```{"))
        };
        let quick = |path: &Path| self.render_time.as_ref().is_some_and(|(last, time)| last == path && *time < QUICK);
        if !asked
            && let Job::Quarto(path) = &job
            && !quick(path)
            && self.active.as_ref().is_some_and(has_code)
        {
            return;
        }
        let active = self.active.as_ref().and_then(|tab| tab.read(cx).path.clone());
        let active = active.filter(|_| !self.active_is_reference(cx));
        let (root, last, chosen, kind) =
            (self.root(cx).map(Path::to_owned), self.main.clone(), self.engine, self.kind());
        let entry = self.entry.clone();
        let usual = cx.global::<Session>().settings().latex_engine;
        // 正在编译的已经过时
        self.cancel.cancel();
        let cancel = Cancel::default();
        self.cancel = cancel.clone();
        let previous = std::mem::replace(&mut self.build_task, Task::ready(()));
        self.build_task = cx.spawn_in(window, async move |this, cx| {
            // 等它完全停下，两个程序不能同时写一个文件夹
            previous.await;
            if cancel.cancelled() {
                return;
            }
            if asked && !Self::save_all(&this, cx).await {
                return;
            }
            let main = match &job {
                Job::Quarto(path) | Job::Page(path) => Some(path.clone()),
                Job::Latex => {
                    // 普通文件夹里只编译正在写的这个
                    let search = root.clone().filter(|_| kind == Kind::Latex);
                    let find = async move {
                        target::main_file(entry.as_deref(), active.as_deref(), search.as_deref(), last.as_deref())
                    };
                    cx.background_spawn(find).await
                }
            };
            let Some(main) = main else {
                let _ = this.update_in(cx, |this, window, cx| {
                    if asked {
                        this.notify_user(NotificationType::Info, t(Msg::NoticeNoMain).to_owned(), window, cx);
                    }
                });
                return;
            };
            if !Self::ask_trust(&this, &main, root, asked, cx).await.unwrap_or(false) {
                if !asked {
                    let _ = this.update_in(cx, |this, window, cx| this.explain_trust(window, cx));
                }
                return;
            }
            let started = this.update_in(cx, |this, window, cx| {
                match &job {
                    Job::Latex => this.main = Some(main.clone()),
                    Job::Quarto(path) => this.rendered = Some(path.clone()),
                    Job::Page(path) => {
                        this.rendered = Some(path.clone());
                        this.show_page(path, window, cx);
                        return false;
                    }
                }
                this.build = BuildState::Running;
                cx.notify();
                true
            });
            if !started.unwrap_or(false) {
                return;
            }
            let page = matches!(job, Job::Quarto(_)).then(|| main.clone());
            let result = cx.background_spawn({
                let cancel = cancel.clone();
                async move {
                    match job {
                        Job::Latex => latex(&main, chosen, usual, &cancel),
                        _ => render(&main, &cancel),
                    }
                }
            });
            let started = Instant::now();
            let result = result.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 已经有新的一次在等着，状态由它来改
                if !cancel.cancelled() {
                    if let Some(path) = page.filter(|_| result.as_ref().is_ok_and(|r| r.ok)) {
                        this.render_time = Some((path, started.elapsed()));
                    }
                    this.built(result, asked, window, cx);
                    if std::mem::take(&mut this.build_again) {
                        // 等这一步的任务结束，新的才能接着跑
                        cx.defer_in(window, |this, window, cx| this.build(false, window, cx));
                    }
                }
            });
        });
    }

    /// 能不能编译这个文件；没有信任过的，用户主动编译时才问。
    async fn ask_trust(
        this: &WeakEntity<Self>,
        main: &Path,
        root: Option<PathBuf>,
        asked: bool,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool> {
        let folder = root.filter(|root| project::contains(root, main));
        let folder = folder.or_else(|| main.parent().map(Path::to_owned)).unwrap_or_default();
        if this.update(cx, |_, cx| cx.global::<Session>().trusts(main))? {
            return Ok(true);
        }
        if asked { Self::prompt_trust(this, &folder, cx).await } else { Ok(false) }
    }

    async fn prompt_trust(this: &WeakEntity<Self>, folder: &Path, cx: &mut AsyncWindowContext) -> Result<bool> {
        let answer = this.update_in(cx, |_, window, cx| {
            window.prompt(
                PromptLevel::Warning,
                &fill(t(Msg::PromptTrust), &[("name", &display_name(folder))]),
                Some(&fill(t(Msg::PromptTrustDetail), &[("path", &folder.display())])),
                &[PromptButton::ok(t(Msg::PromptTrustOk)), PromptButton::cancel(t(Msg::PromptTrustNo))],
                cx,
            )
        })?;
        let trusted = answer.await == Ok(0);
        this.update_in(cx, |this, window, cx| {
            let session = cx.global_mut::<Session>();
            let result = if trusted { session.trust(folder) } else { session.decline_trust(folder) };
            this.report_state(result, window, cx);
            this.refresh_git(cx);
        })?;
        Ok(trusted)
    }

    /// 刚打开一个项目：还没说过信不信任就问一次，编译和 Git 都不用再问。
    pub(super) fn welcome_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.root(cx).map(Path::to_owned) else { return };
        if cx.global::<Session>().should_ask_trust(&folder) {
            cx.spawn_in(window, async move |this, cx| {
                let _ = Self::prompt_trust(&this, &folder, cx).await;
            })
            .detach();
        }
    }

    /// 保存了却没有编译，要说一声为什么；每个项目只说一次。
    fn explain_trust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.trust_explained, true) {
            self.notify_user(NotificationType::Info, t(Msg::NoticeNotTrusted).to_owned(), window, cx);
        }
    }

    fn built(&mut self, result: Result<Built, Stopped>, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let output = match result {
            Ok(output) => output,
            Err(Stopped::Cancelled) => return self.build = BuildState::Idle,
            Err(Stopped::Because(text)) => {
                self.build = BuildState::Failed;
                return self.notify_user(NotificationType::Error, text, window, cx);
            }
        };
        self.build = if output.ok { BuildState::Done } else { BuildState::Failed };
        let failed = output.problems.iter().any(|p| p.level == Level::Error);
        self.problems.update(cx, |problems, cx| problems.set(output.problems, output.log, cx));
        // 用户要编译时，出错就打开问题面板，改好了再收起来。自动编译常常是写到一半，只在状态栏里说
        let open = self.dock.read(cx).is_dock_open(DockPlacement::Bottom);
        if failed && asked && !open {
            self.toggle_problems(window, cx);
            self.opened_problems = true;
        } else if !failed && std::mem::take(&mut self.opened_problems) && open {
            self.toggle_problems(window, cx);
        }
        match output.result {
            Some(path) if is_pdf(&path) => {
                // 以前直接放在主文件旁边的那一份不会再更新，留着会看错
                let old = self.main.as_ref().map(|main| main.with_extension("pdf")).filter(|old| *old != path);
                let old = self.pdfs.iter().position(|pdf| old.as_deref() == Some(pdf.read(cx).path()));
                self.show_pdf(path, !output.ok, window, cx);
                if let Some(old) = old {
                    let old = self.pdfs.remove(old);
                    self.dock.update(cx, |dock, cx| dock.remove_panel(old, window, cx));
                }
            }
            Some(path) if has_extension(&path, &["html", "htm"]) => self.show_page(&path, window, cx),
            // 保存时自动更新的，不用每次都说
            Some(path) if asked => {
                let text = fill(t(Msg::NoticeRendered), &[("path", &path.display())]);
                self.notify_user(NotificationType::Success, text, window, cx);
            }
            _ => {}
        }
        self.refresh_files(cx);
        self.remember(window, cx);
    }

    pub(super) fn cancel_build(&mut self, cx: &mut Context<Self>) {
        self.cancel.cancel();
        self.build = BuildState::Idle;
        cx.notify();
    }

    /// 编译完成并且显示出结果之前一直等着，给测试用。
    pub fn wait_for_build(&mut self) -> Task<()> {
        std::mem::replace(&mut self.build_task, Task::ready(()))
    }
}
