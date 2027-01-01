//! LaTeX numbers in the outline and completion.

use overglyph_core::language::Language;
use overglyph_core::outline::Heading;
use overglyph_tex::quicktex::{Kind as What, Named, Numbers};

use super::*;

/// How completion describes a label, for example "Equation (2.4)".
fn describe(named: &Named) -> String {
    let text = match &named.kind {
        What::Part => Msg::NumberPart,
        What::Chapter => Msg::NumberChapter,
        What::Section => Msg::NumberSection,
        What::Appendix => Msg::NumberAppendix,
        What::Equation => Msg::NumberEquation,
        What::Figure => Msg::NumberFigure,
        What::Table => Msg::NumberTable,
        What::Item => Msg::NumberItem,
        What::Theorem(name) => return format!("{name} {}", named.number),
        What::Other => return named.number.clone(),
    };
    fill(t(text), &[("number", &named.number)])
}

/// Writes the numbers onto the matching headings.
fn number(headings: &mut [Heading], path: &Path, numbers: &Numbers) {
    let mut here = numbers.headings.iter().filter(|heading| heading.file == path).peekable();
    for heading in headings {
        while here.next_if(|numbered| numbered.line < heading.line).is_some() {}
        if let Some(numbered) = here.next_if(|numbered| numbered.line == heading.line) {
            heading.number = numbered.number.clone();
        }
    }
}

impl Workspace {
    /// Recomputes the outline of `tab`; for LaTeX, also the numbering of the whole document.
    pub(super) async fn outline_now(this: &WeakEntity<Self>, tab: Entity<Tab>, cx: &mut AsyncApp) -> Result<()> {
        let (text, language, path) = tab.read_with(cx, |tab, cx| (tab.text(cx), tab.language, tab.path.clone()));
        let work = this.update(cx, |this, cx| {
            let latex = language == Language::Latex && !tab.read(cx).reference;
            let root = this.root(cx).filter(|_| this.kind() == Kind::Latex).map(Path::to_owned);
            let (entry, last, known) = (this.entry.clone(), this.main.clone(), this.evidence.clone());
            let unsaved = this.tabs.iter().filter(|_| latex).map(|tab| tab.read(cx)).filter(|tab| tab.dirty());
            let unsaved: Vec<_> = unsaved.filter_map(|tab| Some((tab.path.clone()?, tab.text(cx)))).collect();
            cx.background_spawn(async move {
                let mut headings = outline::outline(&text.to_string(), language);
                let Some(path) = path.filter(|_| latex) else { return (headings, None) };
                let find = || target::main_file(entry.as_deref(), Some(&path), root.as_deref(), last.as_deref());
                let Some(main) = find() else { return (headings, None) };
                let known = known.filter(|(of, _)| *of == main);
                let evidence = known.map_or_else(|| Evidence::from_disk(&main), |(_, evidence)| evidence);
                let unsaved = unsaved.into_iter().map(|(path, text)| (path, text.to_string())).collect();
                let Some(numbers) = Numbers::read(&main, unsaved, evidence.as_ref()) else { return (headings, None) };
                number(&mut headings, &path, &numbers);
                let labels: HashMap<_, _> =
                    numbers.labels.iter().map(|(key, named)| (key.clone(), describe(named))).collect();
                (headings, Some((main, evidence, labels)))
            })
        })?;
        let (headings, found) = work.await;
        this.update(cx, |this, cx| {
            if let Some((main, evidence, labels)) = found {
                // A build may have finished in the meantime, and its result is newer
                if this.evidence.as_ref().is_none_or(|(of, _)| *of != main) {
                    this.evidence = Some((main, evidence));
                }
                this.library.borrow_mut().numbers = labels.into();
            }
            this.outline.update(cx, |outline, cx| outline.set(headings, cx));
        })
    }

    /// How completion describes this LaTeX label, for example "Equation (2.4)".
    pub fn label_meaning(&self, key: &str) -> Option<String> {
        self.library.borrow().numbers.get(key).cloned()
    }

    /// A LaTeX build succeeded, so the real numbers are known.
    pub(super) fn numbers_built(&mut self, main: PathBuf, evidence: Evidence, cx: &mut Context<Self>) {
        self.evidence = Some((main, Some(evidence)));
        self.update_outline(Duration::ZERO, cx);
    }
}
