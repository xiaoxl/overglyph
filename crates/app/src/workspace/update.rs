//! The part of the settings page that updates Overglyph. GitHub is only asked when the user presses the button.

use gpui_kit::component::Disableable as _;
use gpui_kit::component::setting::{SettingGroup, SettingItem};
use host::process::Cancel;
use host::update::{self, Error, Release, Source, Update};

use super::*;

/// The version that is running.
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Where all releases are, for when it can't be done here.
const RELEASES: &str = "https://github.com/xiaoxl/overglyph/releases";

/// How far it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Nothing has been asked yet.
    Idle,
    /// Asking GitHub.
    Asking,
    /// This is the newest version.
    Newest,
    /// There is a newer one.
    Found(Release),
    /// Downloading it.
    Loading(Release),
    /// In place; used from the next start on.
    Ready(String),
    /// Did not work; the reason.
    Failed(String),
}

/// Shared by all windows.
pub struct Updater {
    step: Step,
    source: Source,
    program: Option<PathBuf>,
    progress: f32,
    cancel: Cancel,
    task: Option<Task<()>>,
    /// Follows how much has been downloaded.
    looking: Option<Task<()>>,
    /// Start again once all windows are closed.
    again: bool,
}

struct Shared(Entity<Updater>);

impl Global for Shared {}

impl Updater {
    /// The one of this program.
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(shared) = cx.try_global::<Shared>() {
            return shared.0.clone();
        }
        let updater = cx.new(|cx| {
            cx.on_app_quit(|this: &mut Self, _| {
                if let Some(program) = this.program.as_ref().filter(|_| this.again) {
                    let _ = update::restart(program);
                }
                async {}
            })
            .detach();
            // Asked for now, since later the file with this name is another one
            let program = std::env::current_exe().ok();
            let source = Source::default();
            Self {
                step: Step::Idle,
                source,
                program,
                progress: 0.,
                cancel: Cancel::default(),
                task: None,
                looking: None,
                again: false,
            }
        });
        cx.set_global(Shared(updater.clone()));
        updater
    }

    /// How far it is.
    pub fn step(&self) -> &Step {
        &self.step
    }

    /// Uses these instead, for tests.
    pub fn use_source(&mut self, source: Source, program: PathBuf) {
        (self.source, self.program) = (source, Some(program));
    }

    /// Asks which version is the newest.
    pub fn ask(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Asking;
        self.cancel = Cancel::default();
        let (source, cancel) = (self.source.clone(), self.cancel.clone());
        let work = cx.background_spawn(async move { update::newest(&source, &cancel) });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.step = match result {
                    Ok(release) if release.is_newer_than(VERSION) => Step::Found(release),
                    Ok(_) => Step::Newest,
                    Err(e) => this.failed(&e),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Downloads the version that was found, puts it in place and restarts.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        let Step::Found(release) = &self.step else { return };
        let Some(update) = self.program.as_ref().and_then(|program| Update::new(program, release)) else { return };
        let release = release.clone();
        self.step = Step::Loading(release.clone());
        (self.progress, self.cancel) = (0., Cancel::default());
        let (running, cancel) = (update.clone(), self.cancel.clone());
        let work = cx.background_spawn(async move { running.install(&cancel) });
        self.looking = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let now = update.progress();
                let shown = this.update(cx, |this, cx| {
                    this.progress = now;
                    cx.notify();
                });
                if shown.is_err() {
                    break;
                }
            }
        }));
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.looking = None;
                match result {
                    Ok(()) => {
                        this.step = Step::Ready(release.version);
                        this.restart(cx);
                    }
                    Err(Error::Cancelled) => this.step = Step::Found(release),
                    Err(e) => this.step = this.failed(&e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Closes all windows, asking about unsaved files as usual, and starts the new version.
    fn restart(&mut self, cx: &mut Context<Self>) {
        self.again = true;
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            crate::quit(
                move |cx| {
                    // The user would rather stay; it is used from the next start on
                    let _ = this.update(cx, |this, _| this.again = false);
                },
                cx,
            )
        });
    }

    /// Whether it starts again once all windows are closed.
    pub fn restarts(&self) -> bool {
        self.again
    }

    fn failed(&self, error: &Error) -> Step {
        Step::Failed(match error {
            Error::NoRelease => t(Msg::UpdateNoRelease).to_owned(),
            Error::Cancelled => t(Msg::GitCancelled).to_owned(),
            Error::Damaged => t(Msg::UpdateDamaged).to_owned(),
            Error::Network(why) => fill(t(Msg::UpdateNetwork), &[("error", why)]),
            Error::Files(why) => {
                let home = self.program.as_deref().and_then(Path::parent).unwrap_or(Path::new(""));
                fill(t(Msg::UpdateFiles), &[("path", &home.display()), ("error", why)])
            }
        })
    }

    /// Everything as one group of the settings page.
    pub(super) fn group(this: &Entity<Self>) -> SettingGroup {
        let view = this.clone();
        let keywords = ["update", "upgrade", "version", "升级", "更新", "版本"];
        SettingGroup::new().item(SettingItem::render(move |_, _, cx| view.read(cx).rows(&view, cx)).keywords(keywords))
    }

    fn rows(&self, this: &Entity<Self>, cx: &App) -> Div {
        let act = |id: &'static str, label: String, run: fn(&mut Self, &mut Context<Self>)| {
            let this = this.downgrade();
            Button::new(id).small().label(label).on_click(move |_, _, cx| {
                let _ = this.update(cx, run);
            })
        };
        let link = |id: &'static str, label: Msg, url: &str| {
            let url = url.to_owned();
            Button::new(id).small().link().label(t(label)).on_click(move |_, _, cx| cx.open_url(&url))
        };
        let ask = || act("update-ask", t(Msg::UpdateAsk).to_owned(), Self::ask);
        let all = || link("update-all", Msg::UpdateAll, RELEASES);
        let found = |release: &Release| fill(t(Msg::UpdateFound), &[("version", &release.version)]);
        let (note, buttons) = match &self.step {
            Step::Idle => (t(Msg::UpdateIdle).to_owned(), vec![ask().primary(), all()]),
            Step::Asking => (t(Msg::UpdateAsking).to_owned(), vec![ask().disabled(true), all()]),
            Step::Newest => (t(Msg::UpdateNewest).to_owned(), vec![ask(), all()]),
            Step::Found(release) => {
                let page = if release.page.starts_with("https://github.com/") { &release.page } else { RELEASES };
                let news = link("update-news", Msg::UpdateNews, page);
                match &release.file {
                    Some(file) => {
                        let size = format!("{:.0}", file.size as f64 / 1e6);
                        let label = fill(t(Msg::UpdateInstall), &[("size", &size)]);
                        (found(release), vec![act("update-install", label, Self::install).primary(), news])
                    }
                    None => (format!("{} {}", found(release), t(Msg::UpdateOther)), vec![news]),
                }
            }
            Step::Loading(release) => {
                let done = format!("{:.0}", self.progress * 100.);
                let note = fill(t(Msg::UpdateLoading), &[("version", &release.version), ("n", &done)]);
                let stop = act("update-stop", t(Msg::PromptCancel).to_owned(), |this, cx| {
                    let cancel = this.cancel.clone();
                    cx.background_spawn(async move { cancel.cancel() }).detach();
                });
                (note, vec![stop])
            }
            Step::Ready(version) => {
                let again = act("update-restart", t(Msg::UpdateRestart).to_owned(), Self::restart);
                (fill(t(Msg::UpdateReady), &[("version", version)]), vec![again.primary()])
            }
            Step::Failed(why) => (why.clone(), vec![ask(), all()]),
        };
        let bad = matches!(self.step, Step::Failed(_));
        let color = if bad { cx.theme().danger } else { cx.theme().muted_foreground };
        v_flex()
            .w_full()
            .gap_2()
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(format!("Overglyph {VERSION}")))
            .child(div().text_sm().text_color(color).child(note))
            .child(h_flex().gap_2().children(buttons))
    }
}
