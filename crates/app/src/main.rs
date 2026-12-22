//! 启动 Triscript。命令行参数是要打开的文件或文件夹。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(dirs) = host::dirs::app_dirs()
        && let Ok(journal) = host::journal::Journal::start(&dirs.data.join("logs"), env!("CARGO_PKG_VERSION"), 10)
    {
        journal.record_panics();
    }
    let paths = std::env::args_os().skip(1).map(Into::into).collect();
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        let (session, orphans, errors) = triscript::load_session();
        triscript::init(session, cx);
        triscript::start(paths, orphans, errors, cx);
    });
}
