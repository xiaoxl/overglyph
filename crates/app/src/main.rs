//! Starts Overglyph. The command line arguments are files or folders to open.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The engine Quarto asks for is actually us.
    if let Some(code) = overglyph_quarto::engine::stand_in() {
        std::process::exit(code);
    }
    let mut args = std::env::args_os().skip(1).collect();
    if let Ok(program) = std::env::current_exe() {
        host::update::finish(&program, &mut args);
    }
    host::dirs::adopt_old();
    if let (Some(dirs), Ok(program)) = (host::dirs::app_dirs(), std::env::current_exe()) {
        overglyph_quarto::jupyter::enable(&program, &dirs.cache);
    }
    if let Some(dirs) = host::dirs::app_dirs()
        && let Ok(journal) = host::journal::Journal::start(&dirs.data.join("logs"), env!("CARGO_PKG_VERSION"), 10)
    {
        journal.record_panics();
    }
    let paths = args.into_iter().map(Into::into).collect();
    gpui_kit::application().with_assets(overglyph::Icons).run(move |cx| {
        gpui_kit::init(cx);
        let (session, orphans, errors, problems) = overglyph::load_session();
        overglyph::init(session, cx);
        overglyph::start(paths, orphans, errors, problems, cx);
    });
}
