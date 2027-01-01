//! Previews a single picture of a LaTeX document, such as a `tikzpicture`, in a panel of its own.
//!
//! While the panel is open and the cursor is in a picture, typing updates only that picture. The whole document
//! follows once the cursor has left it.

use overglyph_tex::quicktex::{self, Drawn, Held, Job, Sketch, Sketcher};

use super::*;

/// The cursor has to rest this long in another picture before that one is drawn.
const REST: Duration = Duration::from_millis(200);
/// Small pictures aren't enlarged any further than this.
const LARGEST: f32 = 2.;

/// The panel and the engine behind it.
#[derive(Default)]
pub(super) struct Sketching {
    view: Option<Entity<PdfView>>,
    drawer: Option<Sketcher>,
    /// The cursor was here when it was last looked at.
    place: Option<(EntityId, usize)>,
    /// A picture was changed, and the whole document hasn't been typeset since.
    owed: bool,
    /// What is wrong was found in a picture, not in the whole document.
    wrong: bool,
    busy: bool,
    /// Something changed while it was busy.
    again: bool,
    cancel: Cancel,
    pause: Option<Task<()>>,
    task: Option<Task<()>>,
}

impl Drop for Sketching {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Workspace {
    /// The panel with the picture, for tests.
    pub fn sketch(&self) -> Option<&Entity<PdfView>> {
        self.sketching.as_ref()?.view.as_ref()
    }

    /// The picture around the cursor.
    fn sketch_here(&self, cx: &App) -> Option<Sketch> {
        let tab = self.active.as_ref()?.read(cx);
        let path = tab.path.as_ref().filter(|path| is_tex_source(path) && !tab.reference)?;
        Sketch::at(path, &tab.text(cx).to_string(), tab.editor.read(cx).cursor())
    }

    /// The mistake is in a picture that is being previewed. Pictures often have no blank lines, so a mistake only
    /// counts as being written while the cursor is in its line.
    pub(super) fn is_wrong_picture(&self) -> bool {
        self.sketching.as_ref().is_some_and(|sketching| sketching.wrong)
    }

    /// Opens the panel for the picture around the cursor.
    pub(super) fn preview_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sketch) = self.sketch_here(cx) else {
            return self.notify_user(NotificationType::Info, t(Msg::NoticeNoPicture).to_owned(), window, cx);
        };
        let root = self.root(cx).map(Path::to_owned);
        cx.spawn_in(window, async move |this, cx| {
            if Self::ask_trust(&this, &sketch.file, root, true, cx).await.unwrap_or(false) {
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Some(view) = this.sketch().map(Entity::entity_id) {
                        this.dock.update(cx, |dock, cx| dock.select(view, cx));
                    }
                    this.sketching.get_or_insert_default();
                    this.draw_sketch(sketch, window, cx);
                });
            }
        })
        .detach();
    }

    /// Typing has paused. If the panel is open and the cursor is in a picture, updates that one and returns `true`.
    pub(super) fn update_sketch(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.sketching.is_none() {
            return false;
        }
        let Some(sketch) = self.sketch_here(cx) else {
            self.sketching.iter_mut().for_each(|sketching| (sketching.owed, sketching.wrong) = (false, false));
            return false;
        };
        self.sketching.iter_mut().for_each(|sketching| sketching.owed = true);
        self.draw_sketch(sketch, window, cx);
        true
    }

    /// The cursor may have moved. This is also called on every cursor blink.
    pub(super) fn follow_sketch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.as_ref().filter(|_| self.sketching.is_some()) else { return };
        let place = Some((tab.entity_id(), tab.read(cx).editor.read(cx).cursor()));
        let Some(sketching) = self.sketching.as_mut().filter(|sketching| sketching.place != place) else { return };
        sketching.place = place;
        sketching.pause = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update_in(cx, |this, window, cx| match this.sketch_here(cx) {
                Some(sketch) => this.draw_sketch(sketch, window, cx),
                None => {
                    let Some(sketching) = &mut this.sketching else { return };
                    sketching.wrong = false;
                    let owed = std::mem::take(&mut sketching.owed);
                    if owed && cx.global::<Session>().settings().latex_live {
                        this.build_unsaved(window, cx);
                    }
                }
            });
        }));
    }

    fn draw_sketch(&mut self, sketch: Sketch, window: &mut Window, cx: &mut Context<Self>) {
        let settings = cx.global::<Session>().settings();
        let rest = (Self::speeds_latex(cx) && settings.latex_standby_picture)
            .then(|| Duration::from_secs(settings.latex_standby_minutes as u64 * 60));
        let (usual, chosen) = (settings.latex_engine, self.engine);
        let search = self.root(cx).filter(|_| self.kind() == Kind::Latex).map(Path::to_owned);
        let (entry, last, texts) = (self.entry.clone(), self.main.clone(), self.unsaved_latex(cx));
        let Some(sketching) = &mut self.sketching else { return };
        if sketching.busy {
            sketching.again = true;
            return;
        }
        (sketching.busy, sketching.again) = (true, false);
        let (drawer, cancel) = (sketching.drawer.take(), sketching.cancel.clone());
        sketching.task = Some(cx.spawn_in(window, async move |this, cx| {
            let work = cx.background_spawn(async move {
                let main = target::main_file(entry.as_deref(), Some(&sketch.file), search.as_deref(), last.as_deref())?;
                let job: Job = overglyph_tex::job(&main, target::engine(&main, chosen, usual));
                let drawer = drawer.filter(|drawer| drawer.is_for(&job));
                let mut drawer = drawer.unwrap_or_else(|| Sketcher::new(&job, rest));
                drawer.rest(rest);
                let texts = texts.into_iter().map(|(path, text)| (path, text.to_string())).collect();
                let drawn = drawer.draw(&sketch, texts, &cancel);
                Some((drawer, drawn, sketch))
            });
            let done = work.await;
            let _ = this.update_in(cx, |this, window, cx| this.sketch_drawn(done, window, cx));
        }));
    }

    fn sketch_drawn(
        &mut self,
        done: Option<(Sketcher, Result<Drawn, quicktex::Failure>, Sketch)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sketching) = &mut self.sketching else { return };
        sketching.busy = false;
        sketching.wrong = matches!(&done, Some((_, Ok(Drawn::Held(_)), _)));
        let again = std::mem::take(&mut sketching.again);
        let (drawn, sketch) = match done {
            Some((drawer, Ok(drawn), sketch)) => {
                sketching.drawer = Some(drawer);
                (drawn, Some(sketch))
            }
            Some((_, Err(quicktex::Failure::Cancelled), _)) => return,
            Some((_, Err(_), _)) | None => (Drawn::Unable, None),
        };
        match drawn {
            Drawn::Made(pdf) => {
                self.held = None;
                // Lines in it have nothing to do with lines in the source
                let sync = Some(SyncTex::default());
                match &sketching.view {
                    Some(view) => view.update(cx, |view, cx| view.reload(false, sync, None, cx)),
                    None => {
                        let view = cx.new(|cx| PdfView::new(pdf, sync, cx).named(t(Msg::PictureTitle), LARGEST));
                        sketching.view = Some(view.clone());
                        self._subscriptions.push(cx.subscribe(&view, |this, _, event, _| {
                            if matches!(event, PdfEvent::Closed) {
                                this.sketching = None;
                            }
                        }));
                        self.place_aside(&view, window, cx);
                    }
                }
            }
            Drawn::Same => self.held = None,
            Drawn::Held(problems) => {
                let problem = problems.into_iter().next();
                self.held = problem.zip(sketch).map(|(problem, sketch)| Held {
                    line: problem
                        .line
                        .filter(|_| problem.file.as_ref() == Some(&sketch.file))
                        .unwrap_or(sketch.line + 1),
                    file: sketch.file,
                    open: None,
                    message: problem.message,
                });
            }
            Drawn::Unable => {
                // Without a panel nobody would see that nothing happens
                if sketching.view.is_none() {
                    self.sketching = None;
                }
                self.notify_user(NotificationType::Warning, t(Msg::NoticePictureUnable).to_owned(), window, cx);
            }
        }
        self.show_held(cx);
        if again && let Some(sketch) = self.sketch_here(cx) {
            self.draw_sketch(sketch, window, cx);
        }
        cx.notify();
    }

    /// Ends the engine and closes the panel.
    pub(super) fn close_sketch(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.sketching.take().and_then(|mut sketching| sketching.view.take()) {
            self.dock.update(cx, |dock, cx| dock.remove(view.entity_id(), cx));
        }
    }
}
