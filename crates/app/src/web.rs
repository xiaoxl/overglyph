//! 网页面板：显示 Quarto 的结果、本地 HTML 和普通网址。用系统自带的浏览器内核。

use std::borrow::Cow;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::*;
use gpui_webview::WebView;
use i18n::{Msg, fill, t};
use wry::http::{Request, Response};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebViewBuilder};

use crate::dock::{Panel, Zone};
use crate::sidebar::display_name;

/// 本地文件的网址开头。Windows 的内核只认 http 形式的。
const LOCAL: &str = if cfg!(windows) { "http://overglyph.localhost/" } else { "overglyph://localhost/" };

/// 网页里发生的事。
enum Page {
    Url(String),
    Title(String),
    /// 要打开新窗口。
    Popup(String),
    /// 要下载，或者要打开其他程序。
    Blocked(String),
    /// `page.js` 说的话。
    Said(String),
}

/// 面板要告诉窗口的事。
pub enum WebEvent {
    /// 网页想下载文件或打开其他程序，没有让它做。
    Blocked(String),
    /// 跳到源码的这一行。行号都从 1 开始。
    Jump(usize),
    /// 滚到了源码的这一行。
    Scrolled(usize),
    /// 选中的内容来自这些行；`None` 是取消选中。
    Selected(Option<RangeInclusive<usize>>),
    /// 用户关掉了面板。
    Closed,
}

/// 网页面板。
pub struct WebPanel {
    focus: FocusHandle,
    address: Entity<InputState>,
    /// 建不起来时是原因，比如没有装 WebView2。
    view: Result<Entity<WebView>, String>,
    /// 现在能读哪个文件夹里的本地文件。
    root: Arc<RwLock<Option<PathBuf>>>,
    url: String,
    title: SharedString,
    active: bool,
    /// 正在拖动标签，网页会盖住能放在哪里的提示。
    dragged_over: bool,
    /// 画在哪个窗口里。
    window: WindowId,
    /// 重建网页时要用。
    send: async_channel::Sender<Page>,
    // 要比网页活得久
    context: Option<WebContext>,
    _subscriptions: Vec<Subscription>,
    _pages: Task<()>,
}

impl EventEmitter<WebEvent> for WebPanel {}

impl WebPanel {
    /// 空的网页面板。
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (send, pages) = async_channel::unbounded();
        let root = Arc::new(RwLock::new(None::<PathBuf>));
        // Windows 上默认写在程序旁边，那里不一定能写。Linux 要先准备好 GTK 才能建，用它默认的就行
        let folder = || host::dirs::app_dirs().map(|dirs| dirs.data.join("web"));
        let mut context = (!cfg!(target_os = "linux")).then(|| WebContext::new(folder()));
        let view = build(context.as_mut(), root.clone(), send.clone(), window, cx).map(|view| cx.new(|_| view));
        let address = cx.new(|cx| InputState::new(window, cx).placeholder(t(Msg::WebAddress)));
        let subscriptions = vec![cx.subscribe_in(&address, window, |this, address, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = address.read(cx).value().to_string();
                this.enter(&text, window, cx);
            }
        })];
        let pages = cx.spawn_in(window, async move |this, cx| {
            while let Ok(page) = pages.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_page(page, window, cx)).is_err() {
                    break;
                }
            }
        });
        WebPanel {
            focus: cx.focus_handle(),
            address,
            view,
            root,
            url: String::new(),
            title: "".into(),
            active: true,
            dragged_over: false,
            window: window.window_handle().window_id(),
            send,
            context,
            _subscriptions: subscriptions,
            _pages: pages,
        }
    }

    /// 键盘从网页还给程序。网页是系统的另一个控件，点过以后按键都归它。
    pub fn release_keys(&self, cx: &App) {
        if let Ok(view) = &self.view {
            let _ = view.read(cx).raw().focus_parent();
        }
    }

    /// 显示的是哪个本地文件；普通网页是 `None`。
    pub fn file(&self) -> Option<PathBuf> {
        let path = self.url.strip_prefix(LOCAL)?.split(['?', '#']).next()?;
        Some(self.root.read().unwrap().as_ref()?.join(decode(path)))
    }

    /// 显示本地文件，网页可以读 `root` 里的文件。已经在显示的就重新加载，位置不变。
    pub fn open_file(&mut self, path: &Path, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let same = self.file().is_some_and(|file| file == path);
        let Ok(inside) = path.strip_prefix(root) else { return };
        *self.root.write().unwrap() = Some(root.to_owned());
        if same {
            return self.reload(cx);
        }
        let parts: Vec<_> = inside.components().map(|c| encode(&c.as_os_str().to_string_lossy())).collect();
        self.title = display_name(path).into();
        self.load(format!("{LOCAL}{}", parts.join("/")), window, cx);
    }

    /// 显示这个网址；已经在显示就不动。
    pub fn open_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.url != url {
            self.load(url.to_owned(), window, cx);
        }
    }

    /// 正在显示的网址。
    pub fn url(&self) -> &str {
        &self.url
    }

    /// 标出来自源码这些行的内容，需要时滚过去。
    pub fn mark(&self, lines: Option<RangeInclusive<usize>>, cx: &App) {
        let (from, to) = lines.map_or((0, 0), |lines| (*lines.start(), *lines.end()));
        self.script(&format!("window.__overglyph?.mark({from}, {to}, true)"), cx);
    }

    /// 把来自源码这一行的内容滚到最上面。
    pub fn align(&self, line: usize, cx: &App) {
        self.script(&format!("window.__overglyph?.align({line})"), cx);
    }

    fn script(&self, code: &str, cx: &App) {
        if let Ok(view) = &self.view {
            let _ = view.read(cx).raw().evaluate_script(code);
        }
    }

    fn enter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.trim();
        let path = Path::new(text);
        if path.is_absolute() && path.is_file() {
            if let Some(root) = path.parent() {
                self.open_file(path, root, window, cx);
            }
        } else if !text.is_empty() {
            self.load(full_url(text), window, cx);
        }
    }

    fn load(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(view) = &self.view {
            view.update(cx, |view, _| view.load_url(&url));
        }
        self.at(url, window, cx);
    }

    /// 重新加载。
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Ok(view) = &self.view {
            let _ = view.read(cx).raw().reload();
        }
    }

    /// 现在的网址是这个。
    fn at(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if url == self.url || url == "about:blank" {
            return;
        }
        self.url = url;
        let shown = self.file().map_or_else(|| self.url.clone(), |file| file.display().to_string());
        self.address.update(cx, |address, cx| address.set_value(shown, window, cx));
        cx.notify();
    }

    fn on_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            Page::Url(url) => self.at(url, window, cx),
            Page::Title(title) if !title.trim().is_empty() => {
                self.title = title.into();
                cx.notify();
            }
            Page::Title(_) => {}
            Page::Said(text) => {
                if let Some(event) = heard(&text) {
                    cx.emit(event);
                }
            }
            Page::Popup(url) if allowed(&url) => self.load(url, window, cx),
            Page::Popup(url) | Page::Blocked(url) => cx.emit(WebEvent::Blocked(url)),
        }
    }

    fn open_outside(&self, cx: &mut Context<Self>) {
        match self.file() {
            Some(file) => cx.open_with_system(&file),
            None if !self.url.is_empty() => cx.open_url(&self.url),
            None => {}
        }
    }

    /// 网页是系统的窗口，会盖住我们自己画的东西，也会抢走鼠标，这时要先藏起来。
    fn covered(window: &Window, cx: &App) -> bool {
        let above = |name: &str| window.context_stack().iter().any(|context| context.contains(name));
        // 其他系统上菜单能显示在网页上面
        cx.has_active_drag() || cfg!(windows) && ["PopupMenu", "Popover", "Dialog"].iter().any(|name| above(name))
    }

    /// 标签换到了另一个窗口，网页是系统的控件，要自己跟过去。
    fn follow_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle().window_id();
        if std::mem::replace(&mut self.window, here) == here {
            return;
        }
        if self.view.as_ref().is_ok_and(|view| reparent(view.read(cx), window)) {
            return;
        }
        // 搬不过去就在新窗口里重新打开
        let view = build(self.context.as_mut(), self.root.clone(), self.send.clone(), window, cx);
        self.view = view.map(|mut view| {
            if !self.url.is_empty() {
                view.load_url(&self.url);
            }
            cx.new(|_| view)
        });
    }

    fn update_visible(&self, window: &Window, cx: &mut Context<Self>) {
        let Ok(view) = &self.view else { return };
        let show = self.active && !self.dragged_over && !Self::covered(window, cx);
        if view.read(cx).visible() != show {
            view.update(cx, |view, cx| {
                if show {
                    view.show()
                } else {
                    view.hide()
                }
                cx.notify();
            });
            cx.notify();
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button =
            |id: &'static str, icon: IconName, tip: Msg| Button::new(id).ghost().xsmall().icon(icon).tooltip(t(tip));
        let script =
            |code: &'static str| cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| this.script(code, cx));
        h_flex()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(button("web-back", IconName::ArrowLeft, Msg::WebBack).on_click(script("history.back()")))
            .child(button("web-forward", IconName::ArrowRight, Msg::WebForward).on_click(script("history.forward()")))
            .child(
                button("web-reload", IconName::RefreshCw, Msg::WebReload)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(div().flex_1().min_w_0().child(Input::new(&self.address).xsmall()))
            .child(
                button("web-outside", IconName::ExternalLink, Msg::WebOutside)
                    .on_click(cx.listener(|this, _, _, cx| this.open_outside(cx))),
            )
    }
}

/// 把网页原样搬到这个窗口，不用重新加载。返回搬过去没有。
#[cfg(windows)]
fn reparent(view: &WebView, window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use wry::WebViewExtWindows as _;
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return false };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return false };
    view.raw().reparent(handle.hwnd.get()).is_ok()
}

#[cfg(not(windows))]
fn reparent(_: &WebView, _: &Window) -> bool {
    false
}

fn build(
    context: Option<&mut WebContext>,
    root: Arc<RwLock<Option<PathBuf>>>,
    send: async_channel::Sender<Page>,
    window: &mut Window,
    cx: &mut App,
) -> Result<WebView, String> {
    let tell = move |page| {
        let _ = send.try_send(page);
    };
    let builder = context
        .map_or_else(WebViewBuilder::new, WebViewBuilder::new_with_web_context)
        .with_focused(false)
        .with_custom_protocol("overglyph".to_owned(), move |_, request| {
            let root = root.read().unwrap().clone();
            serve(root.as_deref(), &request)
        })
        .with_navigation_handler({
            let tell = tell.clone();
            move |url| {
                let ok = allowed(&url);
                if !ok {
                    tell(Page::Blocked(url));
                }
                ok
            }
        })
        .with_new_window_req_handler({
            let tell = tell.clone();
            move |url, _| {
                tell(Page::Popup(url));
                NewWindowResponse::Deny
            }
        })
        .with_download_started_handler({
            let tell = tell.clone();
            move |url, _| {
                tell(Page::Blocked(url));
                false
            }
        })
        .with_on_page_load_handler({
            let tell = tell.clone();
            move |event, url| {
                if matches!(event, PageLoadEvent::Started) {
                    tell(Page::Url(url));
                }
            }
        })
        .with_initialization_script(include_str!("page.js"))
        .with_ipc_handler({
            let tell = tell.clone();
            move |request| tell(Page::Said(request.into_body()))
        })
        .with_document_title_changed_handler(move |title| tell(Page::Title(title)));
    WebView::build(builder, window, cx).map_err(|e| e.to_string())
}

/// 听懂 `page.js` 说的话。别的网页也能说，所以只认这几种。
fn heard(text: &str) -> Option<WebEvent> {
    let mut words = text.split(' ');
    let kind = words.next()?;
    let lines: Vec<usize> = words.map(|word| word.parse().ok().filter(|&line| line > 0)).collect::<Option<_>>()?;
    Some(match (kind, &*lines) {
        ("jump", &[line]) => WebEvent::Jump(line),
        ("scroll", &[line]) => WebEvent::Scrolled(line),
        ("select", &[]) => WebEvent::Selected(None),
        ("select", &[from, to]) if from <= to => WebEvent::Selected(Some(from..=to)),
        _ => return None,
    })
}

/// 可以在面板里打开的网址。
fn allowed(url: &str) -> bool {
    ["http://", "https://", "about:", "data:", "blob:", LOCAL].iter().any(|start| url.starts_with(start))
}

/// 补全用户输入的网址。
fn full_url(text: &str) -> String {
    if text.contains("://") {
        text.to_owned()
    } else if ["localhost", "127.0.0.1", "[::1]"].iter().any(|host| text.starts_with(host)) {
        format!("http://{text}")
    } else {
        format!("https://{text}")
    }
}

fn encode(part: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    part.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// 还原 `%E4` 这样的写法。
pub(crate) fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        let code = (bytes[i] == b'%').then(|| text.get(i + 1..i + 3)).flatten();
        match code.and_then(|code| u8::from_str_radix(code, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// 只给 `root` 里面的文件；先解析符号链接和 `..` 再检查。
fn serve(root: Option<&Path>, request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let read = || {
        let root = root?.canonicalize().ok()?;
        let mut path = root.join(decode(request.uri().path().trim_start_matches('/'))).canonicalize().ok()?;
        if path.is_dir() {
            path = path.join("index.html").canonicalize().ok()?;
        }
        path.starts_with(&root).then_some(())?;
        Some((mime(&path), std::fs::read(&path).ok()?))
    };
    let (status, kind, body) = match read() {
        Some((kind, body)) => (200, kind, body),
        None => (404, "text/plain", b"404".to_vec()),
    };
    let response = Response::builder().status(status).header("Content-Type", kind).header("Cache-Control", "no-cache");
    response.body(body.into()).unwrap_or_default()
}

fn mime(path: &Path) -> &'static str {
    let extension = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    match &*extension {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "xml" => "application/xml",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

impl Focusable for WebPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for WebPanel {
    const ZONE: Zone = Zone::Preview;

    fn title(&self) -> SharedString {
        if self.title.is_empty() { t(Msg::WebTitle).into() } else { self.title.clone() }
    }

    fn on_shown(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.active = shown;
        self.update_visible(window, cx);
    }

    fn on_dragged_over(&mut self, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.dragged_over = over;
        self.update_visible(window, cx);
    }

    fn on_closed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(WebEvent::Closed);
    }
}

impl Render for WebPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_window(window, cx);
        // 菜单开没开，这一帧画完才知道
        cx.on_next_frame(window, |this, window, cx| this.update_visible(window, cx));
        let page = match &self.view {
            Ok(view) => view.clone().into_any_element(),
            Err(error) => div().p_4().text_sm().child(fill(t(Msg::WebFailed), &[("error", error)])).into_any_element(),
        };
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .child(self.toolbar(cx))
            .child(div().flex_1().min_h_0().child(page))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use wry::http::Request;

    use super::{LOCAL, allowed, decode, encode, full_url, serve};

    #[test]
    fn serves_only_the_site() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("out");
        std::fs::create_dir_all(root.join("图 a")).unwrap();
        std::fs::write(root.join("图 a/index.html"), "页").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "x").unwrap();
        let get = |root: Option<&Path>, path: &str| {
            let request = Request::builder().uri(format!("{LOCAL}{path}")).body(vec![]).unwrap();
            let response = serve(root, &request);
            (response.status().as_u16(), response.body().to_vec())
        };
        let name = encode("图 a");
        assert_eq!(decode(&name), "图 a");
        assert_eq!(get(Some(&root), &format!("{name}/index.html?x=1")), (200, "页".as_bytes().to_vec()));
        assert_eq!(get(Some(&root), &name).0, 200, "文件夹显示 index.html");
        for path in ["../secret.txt", "%2e%2e/secret.txt", "%2Fetc/passwd", "none.html"] {
            assert_eq!(get(Some(&root), path).0, 404, "{path}");
        }
        assert_eq!(get(None, "x").0, 404);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("secret.txt"), root.join("link.txt")).unwrap();
            assert_eq!(get(Some(&root), "link.txt").0, 404);
        }
    }

    #[test]
    fn checks_urls() {
        assert_eq!(full_url("example.com/a"), "https://example.com/a");
        assert_eq!(full_url("localhost:4000"), "http://localhost:4000");
        assert!(allowed("https://a.b") && allowed(LOCAL));
        assert!(!allowed("file:///etc/passwd") && !allowed("mailto:a@b.c") && !allowed("ms-word:x"));
    }
}
