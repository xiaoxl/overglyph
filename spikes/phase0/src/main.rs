//! The technical validation program for phase 0. See README.md in the same folder for usage.

mod math;
mod measure;
mod pdf;
mod report;
mod samples;
#[cfg(windows)]
mod web;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::*;

const LATEX_HIGHLIGHTS: &str = r#"
[(line_comment) (block_comment)] @comment
[(command_name) (todo_command_name)] @function
["\\begin" "\\end"] @keyword
(curly_group_text (text) @string)
[(inline_formula) (displayed_equation) (math_environment)] @number
(label) @link_text
"#;

const USAGE: &str = "用法：
  phase0                    依次自动测量，结果写进 phase0-report 文件夹
  phase0 edit [文件]        打开编辑器（不给文件就用 1 MB 的样例）
  phase0 long               一行 1 万个汉字
  phase0 big                5 万行
  phase0 md [文件]          Markdown 和公式
  phase0 pdf <文件>         PDF 前几页
  phase0 web <网址或文件>   网页面板，只在 Windows 上可用";

/// What the window shows.
enum Scene {
    Empty,
    Editor(Entity<EditorState>),
    Markdown(Entity<TextViewState>),
    Pdf(Vec<Arc<RenderImage>>),
    #[cfg(windows)]
    Web(Entity<web::WebPane>),
}

struct App0 {
    scene: Scene,
}

impl Render for App0 {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().size_full().bg(cx.theme().background).text_color(cx.theme().foreground);
        match &self.scene {
            Scene::Empty => root.p_4().child("空窗口"),
            Scene::Editor(state) => root.child(
                Editor::new(state)
                    .bordered(false)
                    .h(relative(1.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(15.)),
            ),
            Scene::Markdown(state) => {
                root.child(TextView::new(state).p_4().plugin(math::InlineMath).plugin(math::BlockMath))
            }
            Scene::Pdf(pages) => {
                root.child(div().id("pages").size_full().overflow_y_scroll().children(pages.iter().map(|p| {
                    let s = p.size(0);
                    let w = 800.;
                    img(p.clone()).w(px(w)).h(px(w * s.height.0 as f32 / s.width.0 as f32)).mb_4()
                })))
            }
            #[cfg(windows)]
            Scene::Web(pane) => root.child(pane.clone()),
        }
    }
}

fn editor(text: String, language: &str, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    let state = cx.new(|cx| {
        EditorState::new(window, cx).language(language.to_owned()).line_number(true).soft_wrap(true).default_value(text)
    });
    state.update(cx, |s, cx| s.focus(window, cx));
    state
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("读不了 {path}：{e}"))
}

fn build_scene(name: &str, arg: Option<&str>, window: &mut Window, cx: &mut App) -> Scene {
    match name {
        "edit" => {
            let text = arg.map_or_else(|| samples::latex(0, 1 << 20), read);
            let ext = arg.and_then(|a| Path::new(a).extension()?.to_str());
            let language = if matches!(ext, Some("md" | "qmd")) { "markdown" } else { "latex" };
            Scene::Editor(editor(text, language, window, cx))
        }
        "big" => Scene::Editor(editor(samples::latex(50_000, 0), "latex", window, cx)),
        "long" => Scene::Editor(editor(samples::long_line(10_000), "latex", window, cx)),
        "md" => {
            let text = arg.map_or_else(|| samples::markdown(150), read);
            Scene::Markdown(cx.new(|cx| TextViewState::markdown(&text, cx).scrollable(true)))
        }
        "pdf" => Scene::Pdf(measure::load_pdf(arg.expect("要给一个 PDF 文件"))),
        #[cfg(windows)]
        "web" => {
            let url = web_url(arg.expect("要给网址或文件"));
            Scene::Web(cx.new(|cx| web::WebPane::new(&url, window, cx)))
        }
        _ => Scene::Empty,
    }
}

#[cfg(windows)]
fn web_url(arg: &str) -> String {
    if arg.contains("://") {
        return arg.to_owned();
    }
    let path = std::fs::canonicalize(arg).unwrap_or_else(|e| panic!("找不到 {arg}：{e}"));
    let path = path.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    format!("file:///{path}")
}

fn open(name: String, arg: Option<String>, measuring: bool, started: Instant) {
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        math::load_fonts(cx).expect("公式字体装得进去");
        LanguageRegistry::singleton().register(
            "latex",
            &LanguageConfig::new(
                "latex",
                codebook_tree_sitter_latex::LANGUAGE.into(),
                vec![],
                LATEX_HIGHLIGHTS,
                "",
                "",
            ),
        );
        cx.on_window_closed(|cx, _| cx.quit()).detach();

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1200.), px(800.)), cx)),
            titlebar: Some(TitlebarOptions { title: Some(format!("phase0 {name}").into()), ..Default::default() }),
            ..Default::default()
        };
        let (scene, first_frame) = (name.clone(), measure::first_frame());
        let opened = gpui_kit::open_window(options, cx, {
            let first_frame = first_frame.clone();
            move |window, cx| {
                window.on_next_frame(move |_, _| first_frame.set(Some(started.elapsed())));
                let scene = build_scene(&scene, arg.as_deref(), window, cx);
                cx.new(|_| App0 { scene })
            }
        });
        cx.spawn(async move |cx| {
            let (window, view) = opened.await.expect("窗口打不开");
            if measuring {
                measure::run(&name, window, view, first_frame, cx).await;
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}

fn main() -> ExitCode {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned();
    match args.first().map(String::as_str) {
        None => return report::run(),
        Some("measure") => open(arg(1).unwrap_or_default(), arg(2), true, started),
        // On Windows, web pages only get drawn with DirectComposition turned off. That has to be set before the process
        // starts, so it starts itself again.
        Some("web") if cfg!(windows) && std::env::var_os(report::WEB_ENV).is_none() => {
            let status = report::this_program(&args.iter().map(String::as_str).collect::<Vec<_>>()).status();
            return if status.is_ok_and(|s| s.success()) { ExitCode::SUCCESS } else { ExitCode::FAILURE };
        }
        Some("web") if !cfg!(windows) => {
            eprintln!("网页面板只在 Windows 上可用");
            return ExitCode::FAILURE;
        }
        Some("pdf" | "web") if args.len() < 2 => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
        Some(name @ ("empty" | "edit" | "long" | "big" | "md" | "pdf" | "web")) => {
            open(name.to_owned(), arg(1), false, started);
        }
        Some(_) => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    #[test]
    fn latex_highlight_query_matches_the_grammar() {
        let language = codebook_tree_sitter_latex::LANGUAGE.into();
        tree_sitter::Query::new(&language, super::LATEX_HIGHLIGHTS).unwrap();
    }
}
