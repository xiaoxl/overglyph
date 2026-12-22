//! 问题面板：编译出来的错误和警告，点一下跳过去。

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanel, Panel, PanelControl, PanelEvent};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use i18n::{Msg, fill, t};
use overglyph_tex::log::{Level, Problem};

use crate::sidebar::display_name;

/// 用户在问题面板里做的事。
pub enum ProblemsEvent {
    /// 打开这个文件，跳到这一行（从 1 开始）。
    Open(PathBuf, Option<usize>),
}

/// 问题面板。
pub struct Problems {
    focus: FocusHandle,
    items: Vec<Problem>,
    log: Option<PathBuf>,
}

impl EventEmitter<ProblemsEvent> for Problems {}
impl EventEmitter<PanelEvent> for Problems {}

impl Problems {
    /// 空的面板。
    pub fn new(cx: &mut Context<Self>) -> Self {
        Problems { focus: cx.focus_handle(), items: vec![], log: None }
    }

    /// 换成这一次编译的结果。
    pub fn set(&mut self, items: Vec<Problem>, log: Option<PathBuf>, cx: &mut Context<Self>) {
        self.items = items;
        self.log = log;
        cx.notify();
    }

    /// 现在的问题，错误在前。
    pub fn items(&self) -> &[Problem] {
        &self.items
    }

    /// 某种问题有几个。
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

impl BasePanel for Problems {
    fn panel_name(&self) -> &'static str {
        "Problems"
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }
}

impl Panel for Problems {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.items.is_empty() {
            t(Msg::PanelProblems).to_owned()
        } else {
            fill(t(Msg::ProblemsTitle), &[("n", &self.items.len())])
        }
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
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
