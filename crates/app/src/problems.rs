//! The problems panel: errors and warnings from the build; click one to jump to it.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use i18n::{Msg, fill, t};
use overglyph_tex::log::{Level, Problem};

use crate::dock::{Panel, Zone};
use crate::sidebar::display_name;

/// What the user did in the problems panel.
pub enum ProblemsEvent {
    /// Open this file and jump to this line (starting from 1).
    Open(PathBuf, Option<usize>),
}

/// The problems panel.
pub struct Problems {
    focus: FocusHandle,
    items: Vec<Problem>,
    log: Option<PathBuf>,
}

impl EventEmitter<ProblemsEvent> for Problems {}

impl Problems {
    /// An empty panel.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Problems { focus: cx.focus_handle(), items: vec![], log: None }
    }

    /// Replaces the contents with the result of this build.
    pub fn set(&mut self, items: Vec<Problem>, log: Option<PathBuf>, cx: &mut Context<Self>) {
        self.items = items;
        self.log = log;
        cx.notify();
    }

    /// The current problems, errors first.
    pub fn items(&self) -> &[Problem] {
        &self.items
    }

    /// The number of problems of one level.
    pub fn count(&self, level: Level) -> usize {
        self.items.iter().filter(|p| p.level == level).count()
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> ListItem {
        let Problem { level, message, file, line } = self.items[ix].clone();
        let (icon, color) = match level {
            Level::Error => (IconName::CircleX, cx.theme().danger),
            Level::Warning => (IconName::TriangleAlert, cx.theme().warning),
            Level::Layout => (IconName::Info, cx.theme().muted_foreground),
        };
        let place = file.as_deref().map(display_name).map(|name| match line {
            Some(line) => format!("{name}:{line}"),
            None => name,
        });
        ListItem::new(ix)
            .py_0p5()
            .px_2()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(icon).small().text_color(color))
                    .child(div().flex_1().min_w_0().truncate().child(message.replace('\n', " · ")))
                    .child(div().flex_none().text_color(cx.theme().muted_foreground).children(place)),
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                if let Some(file) = &file {
                    cx.emit(ProblemsEvent::Open(file.clone(), line));
                }
            }))
    }
}

impl Focusable for Problems {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for Problems {
    const ZONE: Zone = Zone::Bottom;

    fn title(&self) -> SharedString {
        if self.items.is_empty() {
            t(Msg::PanelProblems).into()
        } else {
            fill(t(Msg::ProblemsTitle), &[("n", &self.items.len())]).into()
        }
    }

    fn closable(&self) -> bool {
        false
    }
}

impl Render for Problems {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let log = self.log.clone().map(|log| {
            let open = Button::new("open-log").ghost().xsmall().label(t(Msg::ProblemsOpenLog));
            let open = open.on_click(cx.listener(move |_, _, _, cx| cx.emit(ProblemsEvent::Open(log.clone(), None))));
            h_flex().flex_none().justify_end().px_2().py_1().child(open)
        });
        let base = v_flex().size_full().track_focus(&self.focus);
        let base = if self.items.is_empty() {
            let text = div().flex_1().p_3().text_sm().text_color(cx.theme().muted_foreground);
            base.child(text.child(t(Msg::ProblemsEmpty)))
        } else {
            let rows = cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|ix| this.row(ix, cx)).collect::<Vec<_>>()
            });
            base.child(uniform_list("problems", self.items.len(), rows).flex_1().min_h_0())
        };
        base.children(log)
    }
}
