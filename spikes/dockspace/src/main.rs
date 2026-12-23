//! 三种真的面板放进 dockspace，看拆成系统窗口再拖回时，内容、输入和位置还在不在。
//!
//! `dockspike a.pdf`。每件要紧的事都写到标准输出，脚本靠它判断。

use std::path::PathBuf;
use std::time::Duration;

use dockspace::{
    Axis, ClosePolicy, DockClassId, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, ItemId, ItemPolicyRule,
    MAIN_ROOT, MAIN_SURFACE, TabKey,
};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::*;
use gpui_kit_dockspace::{DockPanel, DockSurfaceView, DockWorkspace};
use gpui_webview::WebView;
use overglyph::preview::PdfView;
use overglyph::session::Session;

const PAGE: &str = r#"<!doctype html><meta charset=utf-8><style>body{font:16px sans-serif;height:3000px}</style>
<h1>Web page</h1><p>Seconds since loading: <b id=n>0</b></p><input id=i placeholder="type here">
<script>let n=0;window.ipc.postMessage('loaded');
setInterval(()=>{document.getElementById('n').textContent=++n},1000);
document.getElementById('i').addEventListener('input',e=>window.ipc.postMessage('typed '+e.target.value+' at '+n))</script>"#;

enum Content {
    Editor(Entity<EditorState>),
    Pdf(Entity<PdfView>),
    Web(Option<Entity<WebView>>),
    /// 固定在预览区，预览都拖走以后这一区也还在，才拖得回来。
    Blank,
}

struct Pane {
    title: &'static str,
    content: Content,
    focus: FocusHandle,
    /// 上次画在哪个窗口里。
    window: Option<WindowId>,
}

impl Pane {
    fn new(title: &'static str, content: Content, cx: &mut Context<Self>) -> Self {
        Pane { title, content, focus: cx.focus_handle(), window: None }
    }

    /// 换到另一个窗口了。编辑器和 PDF 不用管，网页是系统控件，要自己跟过去。
    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle().window_id();
        let before = self.window.replace(here);
        if before == Some(here) {
            return;
        }
        println!("{} in window {here:?}, before {before:?}", self.title);
        if let Content::Web(view) = &mut self.content {
            if let Some(view) = view
                && reparent(view.read(cx), window)
            {
                return;
            }
            let builder = wry::WebViewBuilder::new().with_html(PAGE).with_focused(false).with_ipc_handler(|request| {
                println!("web {}", request.body());
            });
            *view = match WebView::build(builder, window, cx) {
                Ok(new) => Some(cx.new(|_| new)),
                Err(e) => {
                    println!("web failed {e}");
                    None
                }
            };
        }
    }
}

/// 把网页原样搬到这个窗口。
#[cfg(windows)]
fn reparent(view: &WebView, window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    use wry::WebViewExtWindows as _;
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return false };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return false };
    let moved = view.raw().reparent(handle.hwnd.get());
    println!("web reparent {moved:?}");
    moved.is_ok()
}

#[cfg(not(windows))]
fn reparent(_: &WebView, _: &Window) -> bool {
    false
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.moved(window, cx);
        let content = match &self.content {
            Content::Editor(state) => Editor::new(state).size_full().into_any_element(),
            Content::Pdf(view) => view.clone().into_any_element(),
            Content::Web(Some(view)) => view.clone().into_any_element(),
            Content::Web(None) => div().child("no web view").into_any_element(),
            Content::Blank => div().p_4().child("Previews appear here").into_any_element(),
        };
        div().size_full().track_focus(&self.focus).child(content)
    }
}

impl DockPanel for Pane {
    // 拖动时只画一个名字，真的面板留在原处，松手才搬
    fn render_drag_preview(&self, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        Some(div().size_full().p_4().bg(rgb(0xf4f4f4)).child(self.title).into_any_element())
    }

    fn title_text(&self, _: &App) -> SharedString {
        self.title.into()
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(match &self.content {
            Content::Editor(state) => state.focus_handle(cx),
            _ => self.focus.clone(),
        })
    }
}

struct Shell {
    surface: Entity<DockSurfaceView>,
}

/// 每个标签中点在屏幕上的位置，给脚本用。
fn places(workspace: &Entity<DockWorkspace>, cx: &mut App) -> String {
    let w = workspace.read(cx);
    let mut tabs = vec![];
    for item in w.dockspace().all_items() {
        let Some(at) = w.dockspace().item_location(item) else { continue };
        let Some(tab) = w.measured_tab_bounds(at.surface, at.node, TabKey::Item(item)) else { continue };
        let Some(handle) = w.surface_window_handle(at.surface) else { continue };
        tabs.push((item, tab.center(), handle));
    }
    tabs.into_iter()
        .filter_map(|(item, center, handle)| {
            let at = handle.update(cx, |_, window, _| window.bounds().origin + center).ok()?;
            Some(format!(" {}:{:.0},{:.0}", item.get(), f32::from(at.x), f32::from(at.y)))
        })
        .collect()
}

impl Shell {
    fn new(pdf: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = |name: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let state = cx.new(|cx| {
                EditorState::new(window, cx).language("markdown").line_number(true).default_value(format!("# {name}\n"))
            });
            cx.subscribe(&state, move |_, state, event, cx| {
                if matches!(event, InputEvent::Change) {
                    println!("{name} text {:?}", state.read(cx).text().to_string());
                }
            })
            .detach();
            cx.new(|cx| Pane::new(name, Content::Editor(state), cx))
        };
        let (one, two) = (editor("one.md", window, cx), editor("two.md", window, cx));
        let view = cx.new(|cx| PdfView::new(pdf, None, cx));
        let pdf = cx.new(|cx| Pane::new("PDF", Content::Pdf(view), cx));
        let web = cx.new(|cx| Pane::new("Web", Content::Web(None), cx));

        let blank = cx.new(|cx| Pane::new("Preview", Content::Blank, cx));

        let ids = [1, 2, 3, 4, 5].map(|n| ItemId::new(std::num::NonZeroU64::new(n).unwrap()));
        let node = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([ids[0], ids[1]]), DockNode::tabs([ids[4], ids[2], ids[3]])],
        );
        let layout = DockLayout::new([DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, node.unwrap()))]);
        // 编辑和预览是两类，不许合并
        let policy = ids.iter().enumerate().fold(
            DockPolicy::default().with_enforce_class_affinity(true).with_contained_floating(false),
            |policy, (i, id)| {
                let class = DockClassId::new(if i < 2 { "edit" } else { "preview" });
                let rule = ItemPolicyRule::default().with_class(class);
                let rule = if i == 4 { rule.with_draggable(false).with_close(ClosePolicy::Disabled) } else { rule };
                policy.with_item_rule(*id, rule)
            },
        );
        let workspace = DockWorkspace::new(layout.unwrap(), policy, cx).unwrap();
        workspace.update(cx, |w, cx| {
            for (id, pane) in ids.into_iter().zip([one, two, pdf, web.clone(), blank]) {
                w.register_panel(id, pane, cx);
            }
            println!("live tear-off {}", w.supports_live_tear_off());
        });
        // 网页是系统控件，标签不在前面时要自己藏起来
        cx.observe(&workspace, move |_, workspace, cx| {
            let w = workspace.read(cx).dockspace();
            let front = w.surfaces().into_iter().any(|s| w.active_items(s).contains(&ids[3]));
            if let Content::Web(Some(view)) = &web.read(cx).content {
                view.clone().update(cx, |view, _| if front { view.show() } else { view.hide() });
            }
            cx.notify();
        })
        .detach();
        cx.spawn({
            let workspace = workspace.clone();
            async move |_, cx| {
                let mut last = String::new();
                loop {
                    cx.background_executor().timer(Duration::from_millis(200)).await;
                    let now = cx.update(|cx| places(&workspace, cx));
                    if now != last {
                        println!("tabs{now}");
                        last = now;
                    }
                }
            }
        })
        .detach();
        let closing = workspace.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            closing.update(cx, |w, cx| w.request_primary_window_close(window, cx)).unwrap_or(true)
        });
        Shell { surface: cx.new(|cx| DockSurfaceView::new(workspace, MAIN_SURFACE, cx)) }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.surface.clone())
    }
}

fn main() {
    let pdf = std::env::args_os().nth(1).map(PathBuf::from).expect("要一个 PDF");
    gpui_kit::application().with_assets(overglyph::Icons).run(move |cx| {
        gpui_kit::init(cx);
        overglyph::init(Session::new(None, None), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds(point(px(20.), px(20.)), size(px(760.), px(560.))))),
            titlebar: Some(TitlebarOptions { title: Some("dockspike".into()), ..Default::default() }),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Shell::new(pdf, window, cx))).detach();
    });
}
