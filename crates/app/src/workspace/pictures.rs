//! Pasting pictures: saves them in the project, then writes them into the body.

use foliosync::quarto::parts::includer;
use overglyph_core::language::Language;
use overglyph_core::picture;

use super::*;
use crate::editor::Pasted;

impl Workspace {
    pub(super) fn paste_pictures(
        &mut self,
        tab: &Entity<Tab>,
        pictures: Vec<Pasted>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (language, path) = (tab.read(cx).language, tab.read(cx).path.clone());
        let Some(path) = path else {
            return self.notify_user(NotificationType::Info, t(Msg::NoticePictureUnsaved).to_owned(), window, cx);
        };
        let root = self.root(cx).map(Path::to_owned);
        let latex = root.clone().filter(|_| self.kind() == Kind::Latex);
        let (entry, last) = (self.entry.clone(), self.main.clone());
        let settings = cx.global::<Session>().settings();
        let latex_text = language == Language::Latex;
        let folder = if latex_text { &settings.picture_folder_latex } else { &settings.picture_folder };
        let rules = crate::picture::rules(folder, &settings.picture_name);
        // The main file may be open and not saved yet
        let open: HashMap<_, _> =
            self.tabs.iter().filter_map(|tab| Some((tab.read(cx).path.clone()?, tab.read(cx).text(cx)))).collect();
        let work = cx.background_spawn(async move {
            // Both LaTeX and Quarto see paths from the main document
            let main = latex_text
                .then(|| target::main_file(entry.as_deref(), Some(&path), latex.as_deref(), last.as_deref()))
                .flatten();
            let outer = root.as_deref().filter(|_| !latex_text);
            let outer = outer.and_then(|root| includer(&path, &picture::documents(root)));
            let base =
                main.as_deref().or(outer.as_deref()).unwrap_or(&path).parent().unwrap_or(Path::new("")).to_owned();
            let mut names = vec![];
            let mut failed = None;
            for pasted in pictures {
                match crate::picture::store(pasted, language, &rules, &base, root.as_deref()) {
                    Ok(file) => names.push(picture::relative(&base, &file)),
                    Err(e) => failed = Some(e),
                }
            }
            let lacks = main.is_some_and(|main| {
                let text = match open.get(&main) {
                    Some(text) => Some(text.to_string()),
                    None => file::load(&main).ok().map(|loaded| loaded.text),
                };
                text.is_some_and(|text| picture::lacks_graphicx(&text))
            });
            (names, failed, lacks)
        });
        let tab = tab.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let (names, failed, lacks) = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(error) = failed {
                    let text = fill(t(Msg::NoticePictureFailed), &[("error", &error)]);
                    this.notify_user(NotificationType::Error, text, window, cx);
                }
                let Some(tab) = tab.upgrade().filter(|_| !names.is_empty()) else { return };
                let unit = " ".repeat(cx.global::<Session>().settings().tab_width);
                let editor = tab.read(cx).editor.clone();
                editor.update(cx, |e, cx| {
                    let text = e.text().to_string();
                    let selected = e.selected_range();
                    // The selection will be replaced
                    let rest = format!("{}{}", &text[..selected.start], &text[selected.end..]);
                    let (new, caret) = picture::insertion(language, &rest, selected.start, &names, &unit);
                    e.replace(new, window, cx);
                    let at = selected.start + caret;
                    e.set_selected_range(at..at, cx);
                });
                if lacks {
                    this.notify_user(NotificationType::Info, t(Msg::NoticeNoGraphicx).to_owned(), window, cx);
                }
                this.refresh_files(cx);
            });
        })
        .detach();
    }
}
