//! 启动 Overglyph。命令行参数是要打开的文件或文件夹。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Quarto 要的引擎其实是我们自己
    if let Some(code) = overglyph_quarto::engine::stand_in() {
        std::process::exit(code);
    }
    host::dirs::adopt_old();
    if let Some(dirs) = host::dirs::app_dirs()
        && let Ok(journal) = host::journal::Journal::start(&dirs.data.join("logs"), env!("CARGO_PKG_VERSION"), 10)
    {
        journal.record_panics();
    }
    let paths = std::env::args_os().skip(1).map(Into::into).collect();
    gpui_kit::application().with_assets(overglyph::Icons).run(move |cx| {
        gpui_kit::init(cx);
        let (session, orphans, errors, problems) = overglyph::load_session();
        overglyph::init(session, cx);
        overglyph::start(paths, orphans, errors, problems, cx);
    });
}
