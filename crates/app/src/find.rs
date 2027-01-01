//! The search panel: finds text in the whole project.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use i18n::{Msg, fill, t};
use overglyph_core::search::{self, FileHits, Query};

use crate::actions::{FindInFiles, with_keys};
use crate::dock::{Panel, Zone};
use crate::sidebar::display_name;

/// How long after typing stops to start searching.
const DELAY: Duration = Duration::from_millis(200);

/// What the search panel reports.
pub enum FindEvent {
    /// A search is about to start; call [`Find::run`] with the folder and the unsaved content.
    Start,
    /// Open the file and select this range of this line (from 0).
    Open(PathBuf, usize, Range<usize>),
}

/// A row in the list.
#[derive(Clone, Copy)]
enum Row {
    File(usize),
    Hit(usize, usize),
}

/// The search panel.
pub struct Find {
    focus: FocusHandle,
    input: Entity<InputState>,
    query: Query,
    root: PathBuf,
    files: Vec<FileHits>,
    folded: HashSet<PathBuf>,
    rows: Vec<Row>,
    /// The sentence below the search box.
    status: SharedString,
    cancel: Arc<AtomicBool>,
    task: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<FindEvent> for Find {}

impl Find {
    /// Nothing searched yet.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t(Msg::FindPlaceholder)));
        let subscription = cx.subscribe(&input, |this, input, event, cx| match event {
            InputEvent::Change => {
                this.query.text = input.read(cx).value().to_string();
                this.restart(DELAY, cx);
            }
            InputEvent::PressEnter { .. } => this.restart(Duration::ZERO, cx),
            _ => {}
        });
        Find {
            focus: cx.focus_handle(),
            input,
            query: Query::default(),
            root: PathBuf::new(),
            files: vec![],
            folded: HashSet::new(),
            rows: vec![],
            status: "".into(),
            cancel: Arc::default(),
            task: Task::ready(()),
            _subscription: subscription,
        }
    }

    /// Lets the user type; if `text` is given, it is filled in first.
    pub fn focus_input(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            if let Some(text) = &text {
                input.set_value(text.clone(), window, cx);
            }
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        if let Some(text) = text {
            self.query.text = text;
            self.restart(Duration::ZERO, cx);
        }
    }

    /// What was found.
    pub fn files(&self) -> &[FileHits] {
        &self.files
    }

    /// Clears the results, when switching projects.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.task = Task::ready(());
        self.files.clear();
        self.status = "".into();
        self.rebuild(cx);
    }

    fn restart(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.task = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = this.update(cx, |_, cx| cx.emit(FindEvent::Start));
        });
    }

    /// Starts searching `root`. `open` is the unsaved content.
    pub fn run(&mut self, root: PathBuf, open: HashMap<PathBuf, String>, cx: &mut Context<Self>) {
        self.clear(cx);
        if self.query.text.is_empty() {
            return;
        }
        let regex = match self.query.compile() {
            Ok(regex) => regex,
            Err(e) => {
                self.status = e.into();
                return;
            }
        };
        self.root = root.clone();
        self.status = t(Msg::FindRunning).into();
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        let (send, found) = async_channel::unbounded();
        let work = cx.background_spawn(async move {
            search::search(&root, &regex, &open, &cancel, |file| {
                let _ = send.try_send(file);
            })
        });
        self.task = cx.spawn(async move |this, cx| {
            while let Ok(first) = found.recv().await {
                // Receive several at a time instead of redrawing for every file.
                let mut batch = vec![first];
                while let Ok(more) = found.try_recv() {
                    batch.push(more);
                }
                let updated = this.update(cx, |this, cx| {
                    this.files.extend(batch);
                    this.files.sort_by(|a, b| a.path.cmp(&b.path));
                    this.rebuild(cx);
                });
                if updated.is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(30)).await;
            }
            let more = work.await;
            let _ = this.update(cx, |this, cx| {
                let n: usize = this.files.iter().map(|f| f.hits.len()).sum();
                let msg = match n {
                    0 => Msg::FindNothing,
                    _ if more => Msg::FindTooMany,
                    _ => Msg::FindFound,
                };
                this.status = fill(t(msg), &[("n", &n), ("files", &this.files.len())]).into();
                cx.notify();
            });
        });
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        for (i, file) in self.files.iter().enumerate() {
            self.rows.push(Row::File(i));
            if !self.folded.contains(&file.path) {
                self.rows.extend((0..file.hits.len()).map(|hit| Row::Hit(i, hit)));
            }
        }
        cx.notify();
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> ListItem {
        let item = ListItem::new(ix).py_0p5().text_sm();
        let muted = cx.theme().muted_foreground;
        match self.rows[ix] {
            Row::File(i) => {
                let FileHits { path, hits } = &self.files[i];
                let folder = path.parent().and_then(|dir| dir.strip_prefix(&self.root).ok()).unwrap_or(Path::new(""));
                let icon = if self.folded.contains(path) { IconName::ChevronRight } else { IconName::ChevronDown };
                let toggled = path.clone();
                item.px_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(Icon::new(icon).xsmall())
                            .child(div().flex_none().child(display_name(path)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(folder.display().to_string()),
                            )
                            .child(div().flex_none().text_xs().text_color(muted).child(hits.len().to_string())),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.folded.remove(&toggled) {
                            this.folded.insert(toggled.clone());
                        }
                        this.rebuild(cx);
                    }))
            }
            Row::Hit(i, hit) => {
                let (path, hit) = (self.files[i].path.clone(), self.files[i].hits[hit].clone());
                let style = HighlightStyle {
                    background_color: Some(crate::preview::mark_color(cx)),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                };
                let text = StyledText::new(hit.text).with_highlights([(hit.mark, style)]);
                item.pl_5().pr_1().child(div().truncate().child(text)).on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(FindEvent::Open(path.clone(), hit.line, hit.columns.clone()));
                }))
            }
        }
    }

    fn options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle = |id: &'static str, icon, tip, on: bool, flip: fn(&mut Query)| {
            let button = Button::new(id).ghost().xsmall().icon(icon).tooltip(t(tip)).selected(on);
            button.on_click(cx.listener(move |this, _, _, cx| {
                flip(&mut this.query);
                this.restart(Duration::ZERO, cx);
                cx.notify();
            }))
        };
        let Query { case, word, regex, .. } = self.query;
        h_flex()
            .child(toggle("find-case", Icon::new(IconName::CaseSensitive), Msg::FindCase, case, |q| q.case ^= true))
            .child(toggle("find-word", Icon::new(IconName::WholeWord), Msg::FindWord, word, |q| q.word ^= true))
            .child(toggle("find-regex", Icon::empty().path("icons/regex.svg"), Msg::FindRegex, regex, |q| {
                q.regex ^= true
            }))
    }
}

impl Focusable for Find {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for Find {
    const ZONE: Zone = Zone::Side;

    fn title(&self) -> SharedString {
        t(Msg::PanelFind).into()
    }

    fn icon(&self) -> Option<Icon> {
        Some(IconName::Search.into())
    }

    fn tip(&self, cx: &App) -> SharedString {
        with_keys(t(Msg::PanelFind), &FindInFiles, cx)
    }

    fn closable(&self) -> bool {
        false
    }
}

impl Render for Find {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows =
            cx.processor(|this, range: Range<usize>, _, cx| range.map(|ix| this.row(ix, cx)).collect::<Vec<_>>());
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .child(div().p_2().child(Input::new(&self.input).small().suffix(self.options(cx))))
            .child(div().px_2().pb_1().text_xs().text_color(cx.theme().muted_foreground).child(self.status.clone()))
            .child(uniform_list("find", self.rows.len(), rows).flex_1().min_h_0())
    }
}
