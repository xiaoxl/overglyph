//! 编译和渲染：LaTeX、Quarto，以及直接显示的网页。

use std::time::{Instant, SystemTime};

use overglyph_core::language::Language;
use overglyph_quarto::engine::Typesetter;
use overglyph_quarto::{self as quarto, Later, Live};
use overglyph_tex::log::Problem;
use overglyph_tex::quicktex::notes::note;
use overglyph_tex::quicktex::{self, Mode, Unsaved, Why};
use overglyph_tex::synctex::SyncTex;

use super::*;

/// 要做什么。
enum Job {
    Latex,
    /// 渲染这个文件，或者整个项目文件夹；`to` 是指定的格式。
    Quarto {
        path: PathBuf,
        to: Option<String>,
    },
    /// 直接显示这个网页。
    Page(PathBuf),
}

/// 做完以后要显示的东西。
struct Built {
    ok: bool,
    result: Option<PathBuf>,
    log: Option<PathBuf>,
    problems: Vec<Problem>,
    /// 从 `.qmd` 做成的 PDF 和它的对应关系；LaTeX 的在 PDF 旁边。
    sync: Option<SyncTex>,
    no_jupyter: bool,
    /// 出错了，显示的还是以前的 PDF。
    old: bool,
    /// 为什么完整地编译。
    why: Option<Why>,
    /// Quarto 文档里的代码没有运行，用的是上次的输出。
    reused: bool,
}

/// 没能开始，或者被取消。
enum Stopped {
    Cancelled,
    Because(String),
}

fn stopped(failure: quicktex::Failure) -> Stopped {
    match failure {
        quicktex::Failure::NoLatexmk => Stopped::Because(t(Msg::NoticeNoLatexmk).to_owned()),
        quicktex::Failure::NoPerl => Stopped::Because(t(Msg::NoticeNoPerl).to_owned()),
        quicktex::Failure::Cancelled => Stopped::Cancelled,
        quicktex::Failure::Io(e) => Stopped::Because(fill(t(Msg::NoticeBuildError), &[("error", &e)])),
    }
}

impl From<quicktex::Output> for Built {
    fn from(output: quicktex::Output) -> Self {
        let quicktex::Output { ok, pdf, log, problems, why, .. } = output;
        // 有错误也可能排得完；日志最后写，PDF 比它早很多就是以前的
        let time = |path: &Option<PathBuf>| std::fs::metadata(path.as_ref()?).ok()?.modified().ok();
        let early = |(pdf, log): (SystemTime, SystemTime)| pdf + Duration::from_secs(1) < log;
        let old = !ok && time(&pdf).zip(time(&log)).is_none_or(early);
        Built { ok, result: pdf, log, problems, sync: None, no_jupyter: false, old, why, reused: false }
    }
}

fn render(
    input: &Path,
    to: Option<&str>,
    vars: &quarto::Vars,
    mut typesetter: Option<&mut Typesetter>,
    cancel: &Cancel,
) -> Result<Built, Stopped> {
    let output =
        quarto::run(input, to, quarto::Setup { execute: true, vars, typesetter: typesetter.as_deref_mut() }, cancel)
            .map_err(|e| match e {
                quarto::Failure::NoQuarto => Stopped::Because(t(Msg::NoticeNoQuarto).to_owned()),
                quarto::Failure::Cancelled => Stopped::Cancelled,
                quarto::Failure::Overwrites(tex) => {
                    Stopped::Because(fill(t(Msg::NoticeTexInTheWay), &[("name", &display_name(&tex))]))
                }
                quarto::Failure::Io(e) => Stopped::Because(fill(t(Msg::NoticeBuildError), &[("error", &e)])),
            })?;
    let quarto::Output { ok, result, problems, sync, no_jupyter, reused, .. } = output;
    Ok(Built {
        ok,
        result,
        log: None,
        problems,
        sync,
        no_jupyter,
        old: !ok,
        why: typesetter.and_then(|typesetter| typesetter.why),
        reused,
    })
}

/// 为什么没有边写边编译。
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Blocked {
    /// 没有信任这个文件夹。
    Untrusted,
    /// 这份 PDF 没有打开。
    Closed(String),
    /// 有 `latexmkrc`。
    Settings,
    /// 还没有编译成过。
    First,
    /// 引擎准备不好，或者排的结果不可靠。
    Engine,
    /// Quarto 文档的代码或设置改了，要存盘才能运行。
    Code,
    /// 这份 Quarto 文档不行。
    Quarto,
}

impl Blocked {
    pub(super) fn label(&self) -> String {
        let why = match self {
            Blocked::Untrusted => t(Msg::StatusLiveUntrusted).to_owned(),
            Blocked::Closed(name) => fill(t(Msg::StatusLiveClosed), &[("name", name)]),
            Blocked::Settings => t(Msg::StatusWhySettings).to_owned(),
            Blocked::First => t(Msg::StatusLiveFirst).to_owned(),
            Blocked::Engine => t(Msg::StatusLiveEngine).to_owned(),
            Blocked::Code => t(Msg::StatusLiveCode).to_owned(),
            Blocked::Quarto => t(Msg::StatusLiveQuarto).to_owned(),
        };
        fill(t(Msg::StatusLiveOff), &[("why", &why)])
    }
}

fn same_file(one: &Path, other: &Path) -> bool {
    one == other || matches!((one.canonicalize(), other.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// 停下这么久，就排没存盘的。
const PAUSE: Duration = Duration::from_millis(300);

/// 渲染比这个快，保存时就自动再跑一遍文档里的代码。
const QUICK: Duration = Duration::from_secs(5);

impl Workspace {
    /// 按正在写的文件和项目类型决定做什么。`pdf`：要 PDF，不管文档自己写的是什么格式。
    fn job(&self, pdf: bool, cx: &App) -> Option<Job> {
        let tab = self.active.as_ref().map(|tab| tab.read(cx)).filter(|tab| !tab.reference);
        let path = tab.and_then(|tab| tab.path.clone());
        let language = tab.filter(|_| path.is_some()).map(|tab| tab.language);
        let in_quarto = self.kind() == Kind::Quarto;
        let quarto = |path: PathBuf| {
            let names = tab.map(|tab| live::formats(&path, &tab.text(cx).to_string())).unwrap_or_default();
            let is_pdf = |name: &&String| quarto::pdf::is_pdf(name);
            // 本来就是 PDF 的也写明格式，才能得到对应关系
            let to = if pdf {
                Some(names.iter().find(is_pdf).cloned().unwrap_or_else(|| "pdf".to_owned()))
            } else {
                names.first().filter(is_pdf).cloned()
            };
            Job::Quarto { path, to }
        };
        Some(match (language, path) {
            (Some(Language::Quarto), Some(path)) => quarto(path),
            (Some(Language::Markdown), Some(path))
                if in_quarto && self.root(cx).is_some_and(|root| project::contains(root, &path)) =>
            {
                quarto(path)
            }
            (Some(Language::Html), Some(path)) => Job::Page(path),
            (_, path) if self.kind() == Kind::Latex || path.as_deref().is_some_and(is_tex_source) => Job::Latex,
            _ if in_quarto => Job::Quarto { path: self.root(cx)?.to_owned(), to: None },
            _ => return None,
        })
    }

    /// 保存这个文件以后要不要自动编译。
    pub(super) fn builds_on_save(&self, path: &Path) -> bool {
        is_tex_source(path) || has_extension(path, &["qmd"]) || self.rendered.as_deref() == Some(path)
    }

    /// 编译或渲染。`asked`：是用户点的，不是保存引起的。
    pub fn build(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.active.as_ref().and_then(|tab| tab.read(cx).path.clone());
        let pdf = !asked && path.is_some_and(|path| self.wants_pdf(&path, cx));
        self.build_as(asked, pdf, window, cx);
    }

    /// 上次把这个 `.qmd` 做成了 PDF，而且 PDF 还开着。
    pub(super) fn wants_pdf(&self, path: &Path, cx: &App) -> bool {
        let pdf = self.rendered_pdfs.get(path);
        pdf.is_some_and(|pdf| self.pdfs.iter().any(|view| view.read(cx).path() == pdf))
    }

    /// 和 [`build`](Self::build) 一样；`pdf`：Quarto 文档要做成 PDF。
    pub(super) fn build_as(&mut self, asked: bool, pdf: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.job(pdf, cx) else {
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
        if !asked && self.work != Work::Idle {
            // 不打断别的编译：一直存的话，长的文档就永远编译不完。没存盘的要给它让位，除非正好在排现在的样子
            self.build_again = true;
            if self.work == (Work::Live { fresh: false }) {
                self.cancel.cancel();
            }
            return;
        }
        self.build_again = false;
        if asked && matches!(job, Job::Latex) {
            self.hurry = Some(host::urgency::hurry());
        }
        // 代码可能要跑很久：用户渲染过一次，而且很快，保存时才再跑
        let has_code = |tab: &Entity<Tab>| {
            let text = tab.read(cx).text(cx).to_string();
            text.lines().any(|line| line.trim_start().starts_with("```{"))
        };
        let quick = |path: &Path| self.render_time.as_ref().is_some_and(|(last, time)| last == path && *time < QUICK);
        if !asked
            && let Job::Quarto { path, .. } = &job
            && !quick(path)
            && self.active.as_ref().is_some_and(has_code)
            && !self.code_is_known(&job, cx)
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
        self.start_work(Work::Build, window, cx, async move |this, cx| {
            if cancel.cancelled() {
                return;
            }
            if asked && !Self::save_all(&this, cx).await {
                return;
            }
            let main = match &job {
                Job::Quarto { path, .. } | Job::Page(path) => Some(path.clone()),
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
            if matches!(job, Job::Quarto { .. }) {
                let _ = Self::look_again(&this, cx).await;
            }
            let mut vars = quarto::Vars::new();
            let started = this.update_in(cx, |this, window, cx| {
                match &job {
                    Job::Latex => this.main = Some(main.clone()),
                    Job::Quarto { path, .. } => {
                        this.rendered = Some(path.clone());
                        vars = this.quarto_vars(path);
                        if asked {
                            this.saved_only.remove(path);
                            this.explain_missing(window, cx);
                        }
                    }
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
            let engine = target::engine(&main, chosen, usual);
            if matches!(job, Job::Latex) {
                let latex = overglyph_tex::job(&main, engine);
                return Self::build_latex(&this, latex, asked, cancel, cx).await;
            }
            let page = matches!(job, Job::Quarto { .. }).then(|| main.clone());
            let kept = this.update(cx, |this, cx| Self::speeds_latex(cx).then(|| this.typesetter.take()));
            let kept = kept.ok().flatten();
            let result = cx.background_spawn({
                let cancel = cancel.clone();
                async move {
                    let Job::Quarto { to, .. } = job else { return (Err(Stopped::Cancelled), None) };
                    let new = || Typesetter::of_this_program(&host::dirs::app_dirs()?.cache);
                    let mut typesetter = kept.and_then(|kept| kept.or_else(new));
                    if let Some(typesetter) = &mut typesetter {
                        typesetter.full = asked;
                    }
                    (render(&main, to.as_deref(), &vars, typesetter.as_mut(), &cancel), typesetter)
                }
            });
            let started = Instant::now();
            let (result, typesetter) = result.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 已经有新的一次在等着，状态由它来改
                if !cancel.cancelled() {
                    if let Some(path) = page.filter(|_| result.as_ref().is_ok_and(|r| r.ok)) {
                        // 重新要了网页，保存时就不再更新 PDF
                        match result.as_ref().ok().and_then(|r| r.result.clone()).filter(|made| is_pdf(made)) {
                            Some(made) => this.rendered_pdfs.insert(path.clone(), made),
                            None => this.rendered_pdfs.remove(&path),
                        };
                        // 没有运行代码的，不知道代码要跑多久
                        if !result.as_ref().is_ok_and(|r| r.reused) {
                            this.render_time = Some((path, started.elapsed()));
                        }
                    }
                    this.built(result, asked, started.elapsed(), window, cx);
                }
            });
            // 结果已经显示了，再把代码的输出记下来
            let Some(mut typesetter) = typesetter else { return };
            let learn = cx.background_spawn(async move {
                typesetter.learn(&cancel);
                typesetter
            });
            let typesetter = learn.await;
            // 渲染时可能关掉了加速
            let _ = this.update(cx, |this, cx| {
                this.typesetter = Self::speeds_latex(cx).then_some(typesetter);
                // 渲染的时候又写了
                let tab = this.active.as_ref().map(|tab| tab.read(cx)).filter(|tab| tab.dirty());
                let path = tab.and_then(|tab| tab.path.clone());
                this.write_again |= path.is_some_and(|path| this.updates_quarto(&path, cx));
            });
        });
    }

    /// 代码以前运行过，也没有改，渲染时不用再运行。
    fn code_is_known(&self, job: &Job, cx: &App) -> bool {
        let Job::Quarto { path, to: Some(to) } = job else { return false };
        let text = self.active.as_ref().map(|tab| tab.read(cx).text(cx).to_string()).unwrap_or_default();
        Self::speeds_latex(cx) && quarto::remembers(path, &text, to, &self.quarto_vars(path))
    }

    /// 前面的停下以后做这件事；做完了，看这期间有没有别的要做。
    fn start_work(
        &mut self,
        work: Work,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl AsyncFnOnce(WeakEntity<Self>, &mut AsyncWindowContext) + 'static,
    ) {
        self.work = work;
        self.watch_wait(cx);
        self.turn += 1;
        let turn = self.turn;
        let previous = std::mem::replace(&mut self.build_task, Task::ready(()));
        self.build_task = cx.spawn_in(window, async move |this, cx| {
            // 等它完全停下，两个程序不能同时写一个文件夹
            previous.await;
            run(this.clone(), cx).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // 后面已经排着新的了
                if this.turn == turn {
                    this.work = Work::Idle;
                    if !this.build_again {
                        this.hurry = None;
                    }
                    this.catch_up(window, cx);
                }
            });
        });
    }

    /// 忙的时候又保存过，或者又写了，再来一次。
    fn catch_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.build_again) {
            // 等这一步的任务结束，新的才能接着跑
            cx.defer_in(window, |this, window, cx| this.build(false, window, cx));
        } else if std::mem::take(&mut self.write_again) {
            cx.defer_in(window, |this, window, cx| this.build_unsaved(window, cx));
        }
    }

    /// 复制最近编译的记录，说明为什么快、为什么慢。
    pub(super) fn copy_build_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = cx.global::<Session>().settings();
        let main = self.main.clone();
        let mut lines = vec![
            format!("Overglyph {} · {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH),
            format!(
                "auto_build {} · latex_live {} · latex_standby {} · auto_save {} · sync {}",
                settings.auto_build, settings.latex_live, settings.latex_standby, settings.auto_save, settings.sync
            ),
            format!("kind {:?} · engine {:?} (default {:?})", self.kind(), self.engine, settings.latex_engine),
            format!("folder {:?}", self.root(cx)),
            format!("main {main:?} · chosen {:?}", self.entry),
            format!("writing {:?}", self.active.as_ref().and_then(|tab| tab.read(cx).path.clone())),
            format!("PDF {:?}", self.pdfs.iter().map(|pdf| pdf.read(cx).path().to_owned()).collect::<Vec<_>>()),
            format!("blocked {:?} · held {:?}", self.blocked, self.held.as_ref().map(|held| held.line)),
        ];
        if let Some(main) = &main {
            lines.push(format!("trusted {}", cx.global::<Session>().trusts(main)));
            lines.push(format!("latexmkrc {:?}", quicktex::latexmk::setting_files(main)));
        }
        let latexmk = host::tools::known().0.get(&host::tools::Tool::Latexmk).cloned();
        lines.push(format!("latexmk {:?}", latexmk.map(|spot| (spot.path, spot.version))));
        let mut load = host::urgency::Load::default();
        load.look();
        std::thread::sleep(Duration::from_millis(200));
        lines.push(format!(
            "cpu {:.0}% · priority {:?}{} · usual {:?}",
            load.look(),
            host::urgency::level(),
            if host::urgency::refused() { " (refused)" } else { "" },
            self.usual
        ));
        lines.push(String::new());
        lines.extend(quicktex::notes::all());
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        self.notify_user(NotificationType::Info, t(Msg::NoticeReportCopied).to_owned(), window, cx);
    }

    /// 停下来一会儿，就把没存盘的 LaTeX 也排出来。每次按键都会来。
    pub(super) fn build_after_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Work::Live { fresh } = &mut self.work {
            *fresh = false;
        }
        let settings = cx.global::<Session>().settings();
        if !settings.latex_live {
            return;
        }
        self.pause = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let _ = this.update_in(cx, |this, window, cx| this.build_unsaved(window, cx));
        });
    }

    /// 没存盘的 LaTeX 源码。只拿一份引用，转成文字放到后台做。
    fn unsaved_latex(&self, cx: &App) -> Vec<(PathBuf, Rope)> {
        let tabs = self.tabs.iter().map(|tab| tab.read(cx)).filter(|tab| tab.dirty() && !tab.reference);
        // 别的编码存盘以后不是这个样子
        let tabs = tabs.filter(|tab| matches!(tab.format.encoding, Encoding::Utf8 | Encoding::Utf8Bom));
        tabs.filter_map(|tab| Some((tab.path.clone().filter(|path| is_tex_source(path))?, tab.text(cx)))).collect()
    }

    /// 用等着的引擎排编辑器里的样子。没有引擎、排不出来，都不出声，等存盘以后正常编译。
    pub(super) fn build_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active.as_ref().and_then(|tab| tab.read(cx).path.clone()) else { return };
        if self.work != Work::Idle {
            self.write_again = true;
            return;
        }
        self.write_again = false;
        if self.wants_pdf(&path, cx) {
            return self.build_unsaved_quarto(path, window, cx);
        }
        if !is_tex_source(&path) || !Self::speeds_latex(cx) || self.must_rest(window, cx) {
            return;
        }
        let cancel = Cancel::default();
        self.cancel = cancel.clone();
        let search = self.root(cx).filter(|_| self.kind() == Kind::Latex).map(Path::to_owned);
        let (entry, last) = (self.entry.clone(), self.main.clone());
        self.start_work(Work::Live { fresh: false }, window, cx, async move |this, cx| {
            let main = cx.background_spawn(async move {
                target::main_file(entry.as_deref(), Some(&path), search.as_deref(), last.as_deref())
            });
            let Some(main) = main.await else { return note("while typing: no main file") };
            let taken = this.update(cx, |this, cx| {
                let made = main.with_file_name(quicktex::OUT).join(main.with_extension("pdf").file_name()?);
                // 看着 PDF 才值得排；还没有 PDF 就做一份
                let shown = this.pdfs.iter().any(|pdf| same_file(pdf.read(cx).path(), &made)) || !made.is_file();
                let trusted = cx.global::<Session>().trusts(&main);
                this.blocked = match (trusted, shown) {
                    (false, _) => Some(Blocked::Untrusted),
                    (_, false) => Some(Blocked::Closed(display_name(&made))),
                    _ => None,
                };
                if let Some(blocked) = &this.blocked {
                    note(format!("while typing: {blocked:?}, {}", main.display()));
                    cx.notify();
                }
                let usual = cx.global::<Session>().settings().latex_engine;
                (trusted && shown && !cancel.cancelled()).then(|| (this.latex.take(), this.engine, usual))
            });
            let Ok(Some((session, chosen, usual))) = taken else { return };
            let _ = this.update(cx, |this, _| this.wait.preparing = true);
            // 等引擎准备好再看文字，这期间写的也就一起排了
            let session = cx
                .background_spawn({
                    let cancel = cancel.clone();
                    async move {
                        // 刚打开的项目，接着用上次的结果
                        let session = session.filter(|session| session.job().main == main).unwrap_or_else(|| {
                            quicktex::Session::resume(overglyph_tex::job(&main, target::engine(&main, chosen, usual)))
                        });
                        while !session.is_ready() && !cancel.cancelled() {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        session
                    }
                })
                .await;
            if session.is_new() || !session.is_plain() {
                let _ = this.update(cx, |this, cx| {
                    if !session.is_plain() {
                        note("while typing: a latexmkrc is in use");
                        this.blocked = Some(Blocked::Settings);
                    } else if this.begun.insert(session.job().main.clone()) {
                        // 没有上次的结果，先完整地编译一次；只替用户做一次，做不成就等用户自己来
                        note("while typing: no earlier result, building first");
                        this.build_again = true;
                    } else {
                        this.blocked = Some(Blocked::First);
                    }
                    this.latex = Self::speeds_latex(cx).then_some(session);
                    cx.notify();
                });
                return;
            }
            let texts = this.update(cx, |this, cx| {
                this.write_again = false;
                this.wait.preparing = false;
                if let Work::Live { fresh } = &mut this.work {
                    *fresh = true;
                }
                this.unsaved_latex(cx)
            });
            let texts = texts.ok().filter(|_| !cancel.cancelled());
            let started = Instant::now();
            let (session, result, evidence) = cx
                .background_spawn({
                    let cancel = cancel.clone();
                    async move {
                        let mut session = session;
                        let texts = texts.map(|texts| texts.into_iter().map(|(p, t)| (p, t.to_string())).collect());
                        let result = texts.and_then(|texts| session.build_unsaved(texts, &cancel).ok());
                        let made = matches!(result, Some(Unsaved::Made(_)));
                        let evidence = session.evidence().filter(|_| made);
                        (session, result, evidence)
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(evidence) = evidence {
                    this.numbers_built(session.job().main.clone(), evidence, cx);
                }
                let (main, ready) = (session.job().main.clone(), session.ready_time());
                this.latex = Self::speeds_latex(cx).then_some(session);
                if cancel.cancelled() {
                    return;
                }
                this.held = None;
                this.blocked = matches!(result, Some(Unsaved::Unable)).then_some(Blocked::Engine);
                match result {
                    Some(Unsaved::Made(output)) => {
                        this.build = if output.ok { BuildState::Done } else { BuildState::Failed };
                        let time = started.elapsed();
                        let slow = this.learn_time(&main, time);
                        this.rest_after(&main, ready);
                        this.spent = Some(Spent { time, saved: false, old: false, why: None, slow, reused: false });
                        this.problems.update(cx, |list, cx| list.set(output.problems, output.log, cx));
                        this.mark_faults(&this.tabs, cx);
                        if let Some(pdf) = output.pdf {
                            this.show_pdf(pdf, false, None, window, cx);
                        }
                    }
                    Some(Unsaved::Held(held)) => this.held = held,
                    Some(Unsaved::Same | Unsaved::Unable) | None => {}
                }
                this.show_held(cx);
                cx.notify();
            });
        });
    }

    /// 这个 Quarto 文档的 PDF 边写边更新。
    pub(super) fn updates_quarto(&self, path: &Path, cx: &App) -> bool {
        let live = cx.global::<Session>().settings().latex_live && Self::speeds_latex(cx);
        live && self.wants_pdf(path, cx) && !self.saved_only.contains(path)
    }

    /// 和 [`build_unsaved`](Self::build_unsaved) 一样，`path` 是做成了 PDF 的 Quarto 文档。
    fn build_unsaved_quarto(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !Self::speeds_latex(cx) || self.saved_only.contains(&path) || self.must_rest(window, cx) {
            return;
        }
        let Some(Job::Quarto { to: Some(to), .. }) = self.job(true, cx) else { return };
        let Some(made) = self.rendered_pdfs.get(&path).cloned() else { return };
        if !cx.global::<Session>().trusts(&path) {
            self.blocked = Some(Blocked::Untrusted);
            return cx.notify();
        }
        let tab = self.active.as_ref().map(|tab| tab.read(cx));
        // 别的编码存盘以后不是这个样子
        let tab = tab.filter(|tab| matches!(tab.format.encoding, Encoding::Utf8 | Encoding::Utf8Bom));
        let Some(text) = tab.map(|tab| tab.text(cx)) else { return };
        let vars = self.quarto_vars(&path);
        let cancel = Cancel::default();
        self.cancel = cancel.clone();
        self.start_work(Work::Live { fresh: true }, window, cx, async move |this, cx| {
            let Ok(kept) = this.update(cx, |this, _| this.typesetter.take()) else { return };
            let started = Instant::now();
            let work = cx.background_spawn({
                let (path, made, cancel) = (path.clone(), made.clone(), cancel.clone());
                async move {
                    let new = || Typesetter::of_this_program(&host::dirs::app_dirs()?.cache);
                    let mut typesetter = kept.or_else(new);
                    let live = typesetter
                        .as_mut()
                        .map(|typesetter| typesetter.live(&path, &to, &text.to_string(), &made, &vars, &cancel));
                    (live.unwrap_or(Live::Later(Later::Never)), typesetter)
                }
            });
            let (live, typesetter) = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.typesetter = typesetter.filter(|_| Self::speeds_latex(cx));
                if cancel.cancelled() {
                    return;
                }
                (this.held, this.blocked) = (None, None);
                match live {
                    Live::Made { sync, problems } => {
                        this.build = if problems.is_empty() { BuildState::Done } else { BuildState::Failed };
                        let time = started.elapsed();
                        let slow = this.learn_time(&path, time);
                        this.rest_after(&path, None);
                        this.spent = Some(Spent { time, saved: false, old: false, why: None, slow, reused: false });
                        this.problems.update(cx, |list, cx| list.set(problems, None, cx));
                        this.mark_faults(&this.tabs, cx);
                        this.show_pdf(made, false, sync, window, cx);
                    }
                    Live::Held(held) => this.held = held,
                    // 没有上次的结果，先存盘的样子做一次；只替用户做一次
                    Live::Later(Later::First) if this.begun.insert(path.clone()) => this.build_again = true,
                    Live::Later(Later::First) => this.blocked = Some(Blocked::First),
                    Live::Later(Later::Save) => this.blocked = Some(Blocked::Code),
                    Live::Later(Later::Never) => {
                        this.saved_only.insert(path);
                        this.blocked = Some(Blocked::Quarto);
                    }
                    Live::Same | Live::Cancelled => {}
                }
                this.show_held(cx);
                cx.notify();
            });
        });
    }

    /// 要不要让引擎提前准备。关掉就只用 `latexmk`。
    pub(super) fn speeds_latex(cx: &App) -> bool {
        let settings = cx.global::<Session>().settings();
        settings.latex_standby && settings.auto_build
    }

    /// 编译 LaTeX。可能先给一个编号还不全对的结果，补完再给一次。
    async fn build_latex(
        this: &WeakEntity<Self>,
        job: quicktex::Job,
        asked: bool,
        cancel: Cancel,
        cx: &mut AsyncWindowContext,
    ) {
        let taken = this.update(cx, |this, cx| (this.latex.take(), Self::speeds_latex(cx)));
        let Ok((session, keep)) = taken else { return };
        // 用户点的总是完整地编译一遍
        let mode = if asked { Mode::Full } else { Mode::Quick };
        let started = Instant::now();
        let (sender, results) = async_channel::unbounded();
        let work = cx.background_spawn({
            let cancel = cancel.clone();
            async move {
                let session = session.filter(|session| *session.job() == job);
                // 用户点的反正要完整地编译
                let start = if keep && !asked { quicktex::Session::resume } else { quicktex::Session::new };
                let mut session = session.unwrap_or_else(|| start(job));
                let mut ok = false;
                let mut each = |output: quicktex::Output| {
                    ok = output.ok;
                    let _ = sender.try_send(Ok(output));
                };
                if let Err(e) = session.build(mode, keep, &cancel, &mut each) {
                    ok = false;
                    let _ = sender.try_send(Err(stopped(e)));
                }
                let evidence = session.evidence().filter(|_| ok);
                (session, evidence)
            }
        });
        while let Ok(result) = results.recv().await {
            let _ = this.update_in(cx, |this, window, cx| {
                // 已经有新的一次在等着，状态由它来改
                if cancel.cancelled() {
                    return;
                }
                let last = result.as_ref().map_or(true, |output| output.last);
                this.built(result.map(Built::from), asked, started.elapsed(), window, cx);
                if !last {
                    this.build = BuildState::Running;
                }
            });
        }
        let (session, evidence) = work.await;
        // 编译时可能关掉了加速
        let _ = this.update(cx, |this, cx| {
            if let Some(evidence) = evidence {
                this.numbers_built(session.job().main.clone(), evidence, cx);
            }
            this.latex = Self::speeds_latex(cx).then_some(session);
            // 别的文件还没有存，刚才排的是它们存盘的样子
            this.write_again |= cx.global::<Session>().settings().latex_live && !this.unsaved_latex(cx).is_empty();
        });
    }

    /// 能不能编译这个文件；没有信任过的，用户主动编译时才问。
    pub(super) async fn ask_trust(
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
                if Self::prompt_trust(&this, &folder, cx).await.unwrap_or(false) {
                    // 信任以后才能显示网页，再找一次
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.looked.clear();
                        this.follow_preview(window, cx);
                    });
                }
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

    fn built(
        &mut self,
        result: Result<Built, Stopped>,
        asked: bool,
        time: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        (self.held, self.spent, self.blocked) = (None, None, None);
        let output = match result {
            Ok(output) => output,
            Err(Stopped::Cancelled) => return self.build = BuildState::Idle,
            Err(Stopped::Because(text)) => {
                self.build = BuildState::Failed;
                return self.notify_user(NotificationType::Error, text, window, cx);
            }
        };
        let latex = output.log.is_some();
        if asked && output.no_jupyter && self.found.environment.missing.is_empty() {
            self.offer_jupyter(window, cx);
        }
        self.build = if output.ok { BuildState::Done } else { BuildState::Failed };
        let main = self.main.clone().filter(|_| latex && output.why.is_none());
        let slow = main.and_then(|main| self.learn_time(&main, time));
        self.spent = Some(Spent { time, saved: true, old: output.old, why: output.why, slow, reused: output.reused });
        let failed = output.problems.iter().any(|p| p.level == Level::Error);
        self.problems.update(cx, |problems, cx| problems.set(output.problems, output.log, cx));
        self.mark_faults(&self.tabs, cx);
        self.show_held(cx);
        // 用户要编译时，出错就打开问题面板，改好了再收起来。自动编译常常是写到一半，只在状态栏里说
        let open = self.dock.read(cx).is_shown(self.problems.entity_id(), cx);
        if failed && asked && !open {
            self.toggle_problems(cx);
            self.opened_problems = true;
        } else if !failed && std::mem::take(&mut self.opened_problems) && open {
            self.toggle_problems(cx);
        }
        match output.result {
            Some(path) if is_pdf(&path) => {
                // 以前直接放在主文件旁边的那一份不会再更新，留着会看错
                let old = self
                    .main
                    .as_ref()
                    .filter(|_| latex)
                    .map(|main| main.with_extension("pdf"))
                    .filter(|old| *old != path);
                let old = self.pdfs.iter().position(|pdf| old.as_deref() == Some(pdf.read(cx).path()));
                self.show_pdf(path.clone(), output.old, output.sync, window, cx);
                if asked && let Some(pdf) = self.pdfs.iter().find(|pdf| pdf.read(cx).path() == path) {
                    // 可能正盖在网页或别的预览下面
                    let id = pdf.entity_id();
                    self.dock.update(cx, |dock, cx| dock.select(id, cx));
                }
                if let Some(old) = old {
                    let old = self.pdfs.remove(old);
                    self.dock.update(cx, |dock, cx| dock.remove(old.entity_id(), cx));
                }
            }
            Some(path) if has_extension(&path, &["html", "htm"]) && self.live.is_none() => {
                if let Some(source) = self.rendered.clone() {
                    self.made_pages.insert(source, path.clone());
                }
                self.show_page(&path, window, cx)
            }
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

    /// 把编译的错误标在这些标签的正文里。
    pub(super) fn mark_faults(&self, tabs: &[Entity<Tab>], cx: &mut Context<Self>) {
        let mut found: HashMap<PathBuf, Vec<(usize, String)>> = HashMap::new();
        for problem in self.problems.read(cx).items().iter().filter(|problem| problem.level == Level::Error) {
            if let (Some(file), Some(line)) = (&problem.file, problem.line) {
                found.entry(file.clone()).or_default().push((line, problem.message.clone()));
            }
        }
        let found = found.into_iter().filter_map(|(file, found)| Some((self.find(&file, cx)?, found)));
        let all: Vec<_> = found.collect();
        for tab in tabs {
            let found = all.iter().filter(|(other, _)| other == tab).flat_map(|(_, found)| found.clone()).collect();
            tab.update(cx, |tab, cx| tab.set_faults(found, cx));
        }
    }

    /// 没有写完的地方，光标离开了才标。
    pub(super) fn show_held(&self, cx: &mut Context<Self>) {
        let held = self.held.as_ref().filter(|held| !self.is_writing_at(held, cx));
        for tab in &self.tabs {
            let here = held.filter(|held| tab.read(cx).path.as_ref() == Some(&held.file));
            let here = here.map(|held| {
                let error = held.open.is_none().then(|| held.message.clone());
                (held.line, error.unwrap_or_else(|| held_label(held)))
            });
            tab.update(cx, |tab, cx| tab.set_half(here, cx));
        }
    }

    pub(super) fn cancel_build(&mut self, cx: &mut Context<Self>) {
        self.cancel.cancel();
        (self.build_again, self.write_again, self.hurry) = (false, false, None);
        self.build = BuildState::Idle;
        cx.notify();
    }

    /// 编译完成并且显示出结果之前一直等着，给测试用。
    pub fn wait_for_build(&mut self) -> Task<()> {
        std::mem::replace(&mut self.build_task, Task::ready(()))
    }
}
