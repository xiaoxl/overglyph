//! Building and rendering: LaTeX, Quarto, and web pages that are shown directly.

use std::time::{Instant, SystemTime};

use overglyph_core::language::Language;
use overglyph_quarto::engine::Typesetter;
use overglyph_quarto::{self as quarto, Later, Live};
use overglyph_tex::log::Problem;
use overglyph_tex::quicktex::notes::note;
use overglyph_tex::quicktex::{self, Mode, Unsaved, Why};
use overglyph_tex::synctex::SyncTex;

use super::*;

/// What to do.
enum Job {
    Latex,
    /// Render this file, or the whole project folder; `to` is the requested format.
    Quarto {
        path: PathBuf,
        to: Option<String>,
    },
    /// Show this web page directly.
    Page(PathBuf),
}

/// What to show when the work is done.
struct Built {
    ok: bool,
    result: Option<PathBuf>,
    log: Option<PathBuf>,
    problems: Vec<Problem>,
    /// The PDF made from a `.qmd` and its sync data; for LaTeX it is next to the PDF.
    sync: Option<SyncTex>,
    no_jupyter: bool,
    /// There was an error, and the PDF being shown is still the earlier one.
    old: bool,
    /// Why it was a full build.
    why: Option<Why>,
    /// The code in the Quarto document was not run; the previous output was used.
    reused: bool,
}

/// It could not start, or was cancelled.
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
        // Typesetting may finish even with errors; the log is written last, so a PDF much older than it is from an
        // earlier build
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
                quarto::Failure::NoQuarto => Stopped::Because(options::no_quarto(quarto::preferred(vars))),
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

/// Why there is no live build while typing.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Blocked {
    /// This folder is not trusted.
    Untrusted,
    /// This PDF is not open.
    Closed(String),
    /// There is a `latexmkrc` that we don't understand; its name, and the line if it is known.
    Settings(Option<(String, usize)>),
    /// It has never been built successfully.
    First,
    /// The engine could not be prepared, or its output is not reliable.
    Engine,
    /// The text runs other programs directly, and it may be half-written.
    Runs,
    /// The code or settings in the Quarto document changed; it has to be saved before they can run.
    Code,
    /// This Quarto document can't be updated this way.
    Quarto,
}

impl Blocked {
    pub(super) fn label(&self) -> String {
        let why = match self {
            Blocked::Untrusted => t(Msg::StatusLiveUntrusted).to_owned(),
            Blocked::Closed(name) => fill(t(Msg::StatusLiveClosed), &[("name", name)]),
            Blocked::Settings(Some((name, line))) => {
                fill(t(Msg::StatusLiveSettings), &[("name", name), ("line", &line.to_string())])
            }
            Blocked::Settings(None) => t(Msg::StatusWhySettings).to_owned(),
            Blocked::First => t(Msg::StatusLiveFirst).to_owned(),
            Blocked::Engine => t(Msg::StatusLiveEngine).to_owned(),
            Blocked::Runs => t(Msg::StatusLiveRuns).to_owned(),
            Blocked::Code => t(Msg::StatusLiveCode).to_owned(),
            Blocked::Quarto => t(Msg::StatusLiveQuarto).to_owned(),
        };
        fill(t(Msg::StatusLiveOff), &[("why", &why)])
    }
}

fn same_file(one: &Path, other: &Path) -> bool {
    one == other || matches!((one.canonicalize(), other.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// After a pause this long, typeset the unsaved text.
const PAUSE: Duration = Duration::from_millis(300);

/// If rendering is faster than this, the code in the document is run again automatically on save.
const QUICK: Duration = Duration::from_secs(5);

impl Workspace {
    /// Decides what to do from the file being written and the project type. `pdf`: a PDF is wanted, whatever format the
    /// document itself specifies.
    fn job(&self, pdf: bool, cx: &App) -> Option<Job> {
        let tab = self.active.as_ref().map(|tab| tab.read(cx)).filter(|tab| !tab.reference);
        let path = tab.and_then(|tab| tab.path.clone());
        let language = tab.filter(|_| path.is_some()).map(|tab| tab.language);
        let in_quarto = self.kind() == Kind::Quarto;
        let quarto = |path: PathBuf| {
            let names = tab.map(|tab| live::formats(&path, &tab.text(cx).to_string())).unwrap_or_default();
            let is_pdf = |name: &&String| quarto::pdf::is_pdf(name);
            // Name the format even if it is already PDF, or there is no sync data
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

    /// Whether to build automatically after this file is saved.
    pub(super) fn builds_on_save(&self, path: &Path) -> bool {
        is_tex_source(path) || has_extension(path, &["qmd"]) || self.rendered.as_deref() == Some(path)
    }

    /// Builds or renders. `asked`: the user requested it, as opposed to a save.
    pub fn build(&mut self, asked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.active.as_ref().and_then(|tab| tab.read(cx).path.clone());
        let pdf = !asked && path.is_some_and(|path| self.wants_pdf(&path, cx));
        self.build_as(asked, pdf, window, cx);
    }

    /// Whether this `.qmd` was last made into a PDF and that PDF is still open.
    pub(super) fn wants_pdf(&self, path: &Path, cx: &App) -> bool {
        let pdf = self.rendered_pdfs.get(path);
        pdf.is_some_and(|pdf| self.pdfs.iter().any(|view| view.read(cx).path() == pdf))
    }

    /// Same as [`build`](Self::build); `pdf`: make the Quarto document into a PDF.
    pub(super) fn build_as(&mut self, asked: bool, pdf: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.job(pdf, cx) else {
            // Plain Markdown needs no rendering, just open the preview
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
            // Don't interrupt another build: with constant saving, a long document would never finish building.
            // Typesetting unsaved text has to give way to it, unless it is typesetting exactly the current text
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
        // The code may take a long time: only run it again on save if the user has rendered it once and it was fast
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
        // The build in progress is out of date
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
                    // In an ordinary folder, only build the file being written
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
                        vars = this.quarto_vars(path, cx);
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
            let kept =
                this.update(cx, |this, cx| Self::speeds_latex(cx).then(|| (this.typesetter.take(), this.keeps(cx))));
            let kept = kept.ok().flatten();
            let keeps = kept.as_ref().map(|(_, keeps)| *keeps).unwrap_or_default();
            let result = cx.background_spawn({
                let cancel = cancel.clone();
                async move {
                    let Job::Quarto { to, .. } = job else { return (Err(Stopped::Cancelled), None) };
                    let new = || Typesetter::of_this_program(&host::dirs::app_dirs()?.cache);
                    let mut typesetter = kept.and_then(|(kept, _)| kept.or_else(new));
                    if let Some(typesetter) = &mut typesetter {
                        typesetter.full = asked;
                        typesetter.keep(keeps);
                    }
                    (render(&main, to.as_deref(), &vars, typesetter.as_mut(), &cancel), typesetter)
                }
            });
            let started = Instant::now();
            let (result, typesetter) = result.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Otherwise a new build is already waiting, and it will update the state
                if !cancel.cancelled() {
                    // What follows only prepares for later
                    this.hurry = None;
                    if let Some(path) = page.filter(|_| result.as_ref().is_ok_and(|r| r.ok)) {
                        // The user asked for a web page again, so saving no longer updates the PDF
                        match result.as_ref().ok().and_then(|r| r.result.clone()).filter(|made| is_pdf(made)) {
                            Some(made) => this.rendered_pdfs.insert(path.clone(), made),
                            None => this.rendered_pdfs.remove(&path),
                        };
                        // If the code was not run, we don't know how long it takes
                        if !result.as_ref().is_ok_and(|r| r.reused) {
                            this.render_time = Some((path, started.elapsed()));
                        }
                    }
                    this.built(result, asked, started.elapsed(), window, cx);
                }
            });
            // The result is already shown; now record the output of the code
            let Some(mut typesetter) = typesetter else { return };
            let learn = cx.background_spawn(async move {
                typesetter.learn(&cancel);
                typesetter
            });
            let typesetter = learn.await;
            // The speedup may have been turned off while rendering
            let _ = this.update(cx, |this, cx| {
                this.typesetter = Some(typesetter);
                this.follow_standby(cx);
                // More was typed while rendering
                let tab = this.active.as_ref().map(|tab| tab.read(cx)).filter(|tab| tab.dirty());
                let path = tab.and_then(|tab| tab.path.clone());
                this.write_again |= path.is_some_and(|path| this.updates_quarto(&path, cx));
            });
        });
    }

    /// Whether the code has run before and has not changed, so rendering need not run it again.
    fn code_is_known(&self, job: &Job, cx: &App) -> bool {
        let Job::Quarto { path, to: Some(to) } = job else { return false };
        let text = self.active.as_ref().map(|tab| tab.read(cx).text(cx).to_string()).unwrap_or_default();
        Self::speeds_latex(cx) && quarto::remembers(path, &text, to, &self.quarto_vars(path, cx))
    }

    /// Does this work after the previous one stops; when done, checks whether anything else came up in the meantime.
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
            // Wait for it to stop completely; two programs must not write to one folder at the same time
            previous.await;
            run(this.clone(), cx).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Otherwise newer work is already queued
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

    /// Goes again if something was saved or typed while busy.
    fn catch_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.build_again) {
            // The new build can only start once the task for this step has ended
            cx.defer_in(window, |this, window, cx| this.build(false, window, cx));
        } else if std::mem::take(&mut self.write_again) {
            cx.defer_in(window, |this, window, cx| this.build_unsaved(window, cx));
        }
    }

    /// Copies the log of recent builds, which explains why they were fast or slow.
    pub(super) fn copy_build_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = cx.global::<Session>().settings();
        let main = self.main.clone();
        let mut lines = vec![
            format!("Overglyph {} · {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH),
            format!(
                "auto_build {} · latex_live {} · latex_standby {} (edit {}, save {}, picture {}, {} min) · auto_save {} · sync {}",
                settings.auto_build,
                settings.latex_live,
                settings.latex_standby,
                settings.latex_standby_edit,
                settings.latex_standby_save,
                settings.latex_standby_picture,
                settings.latex_standby_minutes,
                settings.auto_save,
                settings.sync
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
            lines.push(format!("latexmkrc {:?} · {:?}", quicktex::rc::files(main), quicktex::rc::Settings::of(main)));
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

    /// After a short pause, typesets the unsaved LaTeX as well. Called on every key press.
    pub(super) fn build_after_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Work::Live { fresh } = &mut self.work {
            *fresh = false;
        }
        let settings = cx.global::<Session>().settings();
        if !settings.latex_live && self.sketching.is_none() {
            return;
        }
        self.pause = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let _ = this.update_in(cx, |this, window, cx| this.build_unsaved(window, cx));
        });
    }

    /// The unsaved LaTeX sources. This only takes a reference; converting to text is left to the background.
    pub(super) fn unsaved_latex(&self, cx: &App) -> Vec<(PathBuf, Rope)> {
        let tabs = self.tabs.iter().map(|tab| tab.read(cx)).filter(|tab| tab.dirty() && !tab.reference);
        // With other encodings, the saved file would not look like this
        let tabs = tabs.filter(|tab| matches!(tab.format.encoding, Encoding::Utf8 | Encoding::Utf8Bom));
        tabs.filter_map(|tab| Some((tab.path.clone().filter(|path| is_tex_source(path))?, tab.text(cx)))).collect()
    }

    /// Typesets what is in the editor using the standby engine. If there is no engine or typesetting fails, it stays
    /// silent and leaves it to the normal build after saving.
    pub(super) fn build_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_sketch(window, cx) || !cx.global::<Session>().settings().latex_live {
            return;
        }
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
            let out = cx.background_spawn({
                let main = main.clone();
                async move { quicktex::rc::out(&main) }
            });
            let out = out.await;
            let taken = this.update(cx, |this, cx| {
                let made = main.with_file_name(out).join(main.with_extension("pdf").file_name()?);
                // Only worth typesetting if the PDF is being viewed; if there is no PDF yet, make one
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
            // Look at the text only once the engine is ready, so anything typed in the meantime is typeset too
            let mut session = cx
                .background_spawn({
                    let cancel = cancel.clone();
                    async move {
                        // The project was just opened; continue from the last result
                        let job = overglyph_tex::job(&main, target::engine(&main, chosen, usual));
                        let session = session.filter(|session| *session.job() == job);
                        let session = session.unwrap_or_else(|| quicktex::Session::resume(job));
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
                        let odd = session.blocks().flatten();
                        note(format!("while typing: only latexmk can build this: {odd:?}"));
                        this.blocked = Some(Blocked::Settings(odd.map(|odd| (display_name(&odd.file), odd.line))));
                    } else if this.begun.insert(session.job().main.clone()) {
                        // There is no earlier result, so do a full build first; do this only once on the user's behalf,
                        // and if it fails, wait for them to do it
                        note("while typing: no earlier result, building first");
                        this.build_again = true;
                    } else {
                        this.blocked = Some(Blocked::First);
                    }
                    this.keep_latex(session, cx);
                    cx.notify();
                });
                return;
            }
            let texts = this.update(cx, |this, cx| {
                this.write_again = false;
                this.wait.preparing = false;
                session.keep(this.keeps(cx));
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
                this.keep_latex(session, cx);
                if cancel.cancelled() {
                    return;
                }
                this.held = None;
                this.blocked = match result {
                    Some(Unsaved::Unable) => Some(Blocked::Engine),
                    Some(Unsaved::Runs) => Some(Blocked::Runs),
                    _ => None,
                };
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
                    Some(Unsaved::Same | Unsaved::Unable | Unsaved::Runs) | None => {}
                }
                this.show_held(cx);
                cx.notify();
            });
        });
    }

    /// Whether this Quarto document's PDF is updated while typing.
    pub(super) fn updates_quarto(&self, path: &Path, cx: &App) -> bool {
        let live = cx.global::<Session>().settings().latex_live && Self::speeds_latex(cx);
        live && self.wants_pdf(path, cx) && !self.saved_only.contains(path)
    }

    /// Same as [`build_unsaved`](Self::build_unsaved), where `path` is a Quarto document that was made into a PDF.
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
        // With other encodings, the saved file would not look like this
        let tab = tab.filter(|tab| matches!(tab.format.encoding, Encoding::Utf8 | Encoding::Utf8Bom));
        let Some(text) = tab.map(|tab| tab.text(cx)) else { return };
        let vars = self.quarto_vars(&path, cx);
        let cancel = Cancel::default();
        self.cancel = cancel.clone();
        self.start_work(Work::Live { fresh: true }, window, cx, async move |this, cx| {
            let Ok((kept, keeps)) = this.update(cx, |this, cx| (this.typesetter.take(), this.keeps(cx))) else {
                return;
            };
            let started = Instant::now();
            let work = cx.background_spawn({
                let (path, made, cancel) = (path.clone(), made.clone(), cancel.clone());
                async move {
                    let new = || Typesetter::of_this_program(&host::dirs::app_dirs()?.cache);
                    let mut typesetter = kept.or_else(new);
                    let live = typesetter.as_mut().map(|typesetter| {
                        typesetter.keep(keeps);
                        typesetter.live(&path, &to, &text.to_string(), &made, &vars, &cancel)
                    });
                    (live.unwrap_or(Live::Later(Later::Never)), typesetter)
                }
            });
            let (live, typesetter) = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.typesetter = typesetter;
                this.follow_standby(cx);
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
                    // There is no earlier result, so render the saved version once first; do this only once on the
                    // user's behalf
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

    /// Whether to let the engine prepare in advance. When off, only `latexmk` is used.
    pub(super) fn speeds_latex(cx: &App) -> bool {
        let settings = cx.global::<Session>().settings();
        settings.latex_standby && settings.auto_build
    }

    /// Builds LaTeX. It may first give a result whose numbers are not all correct yet, then another after the remaining
    /// passes.
    async fn build_latex(
        this: &WeakEntity<Self>,
        job: quicktex::Job,
        asked: bool,
        cancel: Cancel,
        cx: &mut AsyncWindowContext,
    ) {
        let taken = this.update(cx, |this, cx| (this.latex.take(), Self::speeds_latex(cx), this.keeps(cx)));
        let Ok((session, keep, keeps)) = taken else { return };
        // A build requested by the user is always a full one
        let mode = if asked { Mode::Full } else { Mode::Quick };
        let started = Instant::now();
        let (sender, results) = async_channel::unbounded();
        let work = cx.background_spawn({
            let cancel = cancel.clone();
            async move {
                let session = session.filter(|session| *session.job() == job);
                // A build requested by the user is a full one anyway
                let start = if keep && !asked { quicktex::Session::resume } else { quicktex::Session::new };
                let mut session = session.unwrap_or_else(|| start(job));
                session.keep(keeps);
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
                // A new build is already waiting, and it will update the state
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
        // The speedup may have been turned off while building
        let _ = this.update(cx, |this, cx| {
            if let Some(evidence) = evidence {
                this.numbers_built(session.job().main.clone(), evidence, cx);
            }
            this.keep_latex(session, cx);
            // Other files are still unsaved, and what was just typeset was their saved version
            this.write_again |= cx.global::<Session>().settings().latex_live && !this.unsaved_latex(cx).is_empty();
        });
    }

    /// Whether this file may be built; if it is not trusted yet, only ask when the user requests the build.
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

    /// A project was just opened: if the user has not said whether they trust it, ask once, so that neither builds nor
    /// Git need to ask again.
    pub(super) fn welcome_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.root(cx).map(Path::to_owned) else { return };
        if cx.global::<Session>().should_ask_trust(&folder) {
            cx.spawn_in(window, async move |this, cx| {
                if Self::prompt_trust(&this, &folder, cx).await.unwrap_or(false) {
                    // Web pages can only be shown once the folder is trusted, so look again
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.looked.clear();
                        this.follow_preview(window, cx);
                    });
                }
            })
            .detach();
        }
    }

    /// Explains why saving did not start a build; only once per project.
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
        // When the user requests a build, errors open the problems panel, and it closes again once they are fixed.
        // Automatic builds often catch half-written text, so those only report in the status bar
        let open = self.dock.read(cx).is_shown(self.problems.entity_id(), cx);
        if failed && asked && !open {
            self.toggle_problems(cx);
            self.opened_problems = true;
        } else if !failed && std::mem::take(&mut self.opened_problems) && open {
            self.toggle_problems(cx);
        }
        match output.result {
            Some(path) if is_pdf(&path) => {
                // The copy that used to be placed next to the main file is no longer updated; leaving it open would be
                // misleading
                let old = self
                    .main
                    .as_ref()
                    .filter(|_| latex)
                    .map(|main| main.with_extension("pdf"))
                    .filter(|old| *old != path);
                let old = self.pdfs.iter().position(|pdf| old.as_deref() == Some(pdf.read(cx).path()));
                self.show_pdf(path.clone(), output.old, output.sync, window, cx);
                if asked && let Some(pdf) = self.pdfs.iter().find(|pdf| pdf.read(cx).path() == path) {
                    // It may be hidden behind a web page or another preview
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
            // No need to say so every time for automatic updates on save
            Some(path) if asked => {
                let text = fill(t(Msg::NoticeRendered), &[("path", &path.display())]);
                self.notify_user(NotificationType::Success, text, window, cx);
            }
            _ => {}
        }
        self.refresh_files(cx);
        self.remember(window, cx);
    }

    /// Marks the build errors in the text of these tabs.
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

    /// Marks the unfinished place, but only once the cursor has left it.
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

    /// Waits until the build is done and its result is shown; for tests.
    pub fn wait_for_build(&mut self) -> Task<()> {
        std::mem::replace(&mut self.build_task, Task::ready(()))
    }
}
