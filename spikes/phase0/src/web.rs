//! The web page panel, only on Windows.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use gpui_webview::WebView;

pub struct WebPane {
    webview: Option<Entity<WebView>>,
    input: Entity<InputState>,
    keys: usize,
    _keys: Subscription,
}

impl WebPane {
    pub fn new(url: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let webview = cx.new(|cx| {
            WebView::build(wry::WebViewBuilder::new(), window, cx).expect("建不了 WebView，请检查 WebView2 运行时")
        });
        webview.update(cx, |w, _| w.load_url(url));
        WebPane {
            webview: Some(webview),
            input: cx.new(|cx| InputState::new(window, cx).placeholder("在这里打字，检查焦点能不能切换")),
            keys: 0,
            _keys: cx.observe_keystrokes(|this: &mut Self, _, _, cx| {
                this.keys += 1;
                cx.notify();
            }),
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.webview = None;
        cx.notify();
    }
}

impl Render for WebPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(Input::new(&self.input))
                    .child(format!("程序收到的按键：{}", self.keys))
                    .child(
                        Button::new("close").label("关闭网页").on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(div().flex_1().children(self.webview.clone()))
    }
}
