//! The web panel: shows Quarto output, local HTML and ordinary URLs, using the system's own browser engine.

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
use quickfolio::quarto::parts::Sample;
use wry::http::{Request, Response};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebViewBuilder};

use crate::dock::{Panel, Zone};
use crate::sidebar::display_name;

/// The URL prefix for local files. The engine on Windows only accepts the http form.
const LOCAL: &str = if cfg!(windows) { "http://overglyph.localhost/" } else { "overglyph://localhost/" };

/// What happened in the page.
enum Page {
    Url(String),
    Title(String),
    /// It wants to open a new window.
    Popup(String),
    /// It wants to download something or open another program.
    Blocked(String),
    /// A message from `page.js`.
    Said(String),
}

/// What the panel tells the window.
pub enum WebEvent {
    /// The page tried to download a file or open another program, and was not allowed to.
    Blocked(String),
    /// Jump to this source line. All line numbers start from 1, and come with the page's number for the file they are
    /// in: 0 is the document itself, the others are files it includes.
    Jump(u32, usize),
    /// Scrolled to this source line.
    Scrolled(u32, usize),
    /// The selected content comes from these lines; empty means the selection was cleared.
    Selected(Vec<(u32, RangeInclusive<usize>)>),
    /// The page has content from included files, or no longer has.
    Parts(Vec<Sample>),
    /// The user closed the panel.
    Closed,
}

/// The web panel.
pub struct WebPanel {
    focus: FocusHandle,
    address: Entity<InputState>,
    /// The reason if it could not be created, for example because WebView2 is not installed.
    view: Result<Entity<WebView>, String>,
    /// The folder whose local files can currently be read.
    root: Arc<RwLock<Option<PathBuf>>>,
    url: String,
    title: SharedString,
    active: bool,
    /// A tab is being dragged, and the page would cover the hints showing where it can be dropped.
    dragged_over: bool,
    /// The window it is drawn in.
    window: WindowId,
    /// Needed when rebuilding the web view.
    send: async_channel::Sender<Page>,
    // Must outlive the web view
    context: Option<WebContext>,
    _subscriptions: Vec<Subscription>,
    _pages: Task<()>,
}

impl EventEmitter<WebEvent> for WebPanel {}

impl WebPanel {
    /// An empty web panel.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (send, pages) = async_channel::unbounded();
        let root = Arc::new(RwLock::new(None::<PathBuf>));
        // On Windows the default is to write next to the program, which may not be writable. On Linux GTK must be set
        // up before this can be created, and its default is fine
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

    /// Gives the keyboard back from the page to the program. The page is a separate system control, and once clicked it
    /// receives all key presses.
    pub fn release_keys(&self, cx: &App) {
        if let Ok(view) = &self.view {
            let _ = view.read(cx).raw().focus_parent();
        }
    }

    /// The local file being shown; `None` for an ordinary web page.
    pub fn file(&self) -> Option<PathBuf> {
        let path = self.url.strip_prefix(LOCAL)?.split(['?', '#']).next()?;
        Some(self.root.read().unwrap().as_ref()?.join(decode(path)))
    }

    /// Shows a local file; the page may read files in `root`. If it is already shown, it is reloaded and keeps its
    /// position.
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

    /// Shows this URL; does nothing if it is already shown.
    pub fn open_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.url != url {
            self.load(url.to_owned(), window, cx);
        }
    }

    /// The URL being shown.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Marks the content that comes from these lines of the files with these numbers, scrolling to it if needed.
    pub fn mark(&self, parts: &[u32], lines: Option<RangeInclusive<usize>>, cx: &App) {
        let (from, to) = lines.map_or((0, 0), |lines| (*lines.start(), *lines.end()));
        self.script(&format!("window.__overglyph?.mark({parts:?}, {from}, {to}, true)"), cx);
    }

    /// Scrolls the content that comes from this line of the file with this number to the top.
    pub fn align(&self, part: u32, line: usize, cx: &App) {
        self.script(&format!("window.__overglyph?.align({part}, {line})"), cx);
    }

    /// Tells the page which included files we know. It doesn't mention content from others.
    pub fn know(&self, parts: &[u32], cx: &App) {
        self.script(&format!("window.__overglyph?.know({parts:?})"), cx);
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

    /// Reloads the page.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Ok(view) = &self.view {
            let _ = view.read(cx).raw().reload();
        }
    }

    /// This is the current URL.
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

    /// The page is a system window that covers what we draw and takes the mouse, so it has to be hidden at these times.
    fn covered(window: &Window, cx: &App) -> bool {
        let above = |name: &str| window.context_stack().iter().any(|context| context.contains(name));
        // On other systems menus can appear on top of the page
        cx.has_active_drag() || cfg!(windows) && ["PopupMenu", "Popover", "Dialog"].iter().any(|name| above(name))
    }

    /// The tab moved to another window; the page is a system control, so we have to move it there ourselves.
    fn follow_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle().window_id();
        if std::mem::replace(&mut self.window, here) == here {
            return;
        }
        if self.view.as_ref().is_ok_and(|view| reparent(view.read(cx), window)) {
            return;
        }
        // If it can't be moved, open it again in the new window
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

/// Moves the page as it is to this window, without reloading. Returns whether it was moved.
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

/// Interprets messages from `page.js`. Other pages can send messages too, so only these few kinds are accepted.
fn heard(text: &str) -> Option<WebEvent> {
    if let Some(parts) = text.strip_prefix("parts ") {
        let parts: Vec<(u32, usize, usize, String)> = serde_json::from_str(parts).ok()?;
        let good = parts.iter().all(|(_, from, to, _)| 0 < *from && from <= to);
        let parts = parts.into_iter().map(|(part, from, to, text)| Sample { part, from, to, text });
        return good.then(|| WebEvent::Parts(parts.collect()));
    }
    let mut words = text.split(' ');
    let kind = words.next()?;
    let numbers: Vec<u32> = words.map(|word| word.parse().ok()).collect::<Option<_>>()?;
    let line = |line: u32| (line > 0).then_some(line as usize);
    Some(match (kind, &*numbers) {
        ("jump", &[part, at]) => WebEvent::Jump(part, line(at)?),
        ("scroll", &[part, at]) => WebEvent::Scrolled(part, line(at)?),
        ("select", numbers) if numbers.len() % 3 == 0 => {
            let ranges = numbers.chunks(3).map(|range| {
                let (from, to) = (line(range[1])?, line(range[2])?);
                (from <= to).then_some((range[0], from..=to))
            });
            WebEvent::Selected(ranges.collect::<Option<_>>()?)
        }
        _ => return None,
    })
}

/// URLs that may be opened in the panel.
fn allowed(url: &str) -> bool {
    ["http://", "https://", "about:", "data:", "blob:", LOCAL].iter().any(|start| url.starts_with(start))
}

/// Completes a URL typed by the user.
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

/// Decodes sequences such as `%E4`.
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

/// Only serves files inside `root`; symlinks and `..` are resolved before checking.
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
        // Whether a menu is open is only known once this frame has been drawn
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

    use super::{LOCAL, Sample, WebEvent, allowed, decode, encode, full_url, heard, serve};

    /// One mistake in the script would silently turn all of it off.
    #[test]
    fn the_script_can_be_parsed() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/src/page.js");
        match std::process::Command::new("node").args(["--check", file]).output() {
            Ok(said) => assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr)),
            Err(_) => eprintln!("没有 node，跳过"),
        }
    }

    #[test]
    fn understands_the_page() {
        assert!(matches!(heard("jump 0 3"), Some(WebEvent::Jump(0, 3))));
        assert!(matches!(heard("scroll 18 1"), Some(WebEvent::Scrolled(18, 1))));
        assert!(matches!(heard("select"), Some(WebEvent::Selected(all)) if all.is_empty()));
        assert!(
            matches!(heard("select 0 1 2 18 4 4"), Some(WebEvent::Selected(all)) if all == [(0, 1..=2), (18, 4..=4)])
        );
        let sample = Sample { part: 18, from: 1, to: 2, text: "a \"b\"".into() };
        assert!(matches!(heard(r#"parts [[18,1,2,"a \"b\""]]"#), Some(WebEvent::Parts(all)) if all == [sample]));
        for bad in
            ["", "jump 3", "jump 0 0", "select 0 3 2", "select 0 1", "open 0 1", "parts [[1,0,2,\"\"]]", "parts x"]
        {
            assert!(heard(bad).is_none(), "{bad}");
        }
    }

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
