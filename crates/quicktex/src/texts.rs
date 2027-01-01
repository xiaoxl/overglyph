//! Sources: the unsaved text in the editor first, the disk only if there is none.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// The sources of one document. All line breaks are treated as `\n`, so that text can be compared before and after
/// saving.
#[derive(Debug, Clone, Default)]
pub(crate) struct Texts {
    dir: PathBuf,
    /// Unsaved text; paths are relative to the main file's folder.
    pub unsaved: HashMap<PathBuf, String>,
}

/// Removes `.` from a path.
pub(crate) fn plain(path: &Path) -> PathBuf {
    path.components().filter(|c| *c != Component::CurDir).collect()
}

impl Texts {
    /// The main file is in `dir`; `unsaved` has full paths. Files outside `dir` are ignored.
    pub fn new(dir: &Path, unsaved: HashMap<PathBuf, String>) -> Self {
        let inside = |(path, text): (PathBuf, String)| {
            let name = plain(path.strip_prefix(dir).ok()?);
            Some((name, if text.contains('\r') { text.replace("\r\n", "\n") } else { text }))
        };
        Self { dir: dir.to_owned(), unsaved: unsaved.into_iter().filter_map(inside).collect() }
    }

    /// Anything that is not UTF-8 is returned as is.
    pub fn bytes(&self, name: &Path) -> Option<Vec<u8>> {
        if let Some(text) = self.unsaved.get(name) {
            return Some(text.clone().into_bytes());
        }
        let bytes = std::fs::read(self.dir.join(name)).ok()?;
        Some(match String::from_utf8(bytes) {
            Ok(text) => {
                let text = text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text);
                if text.contains('\r') { text.replace("\r\n", "\n") } else { text }.into_bytes()
            }
            Err(e) => e.into_bytes(),
        })
    }

    /// `None` if it is not UTF-8.
    pub fn text(&self, name: &Path) -> Option<String> {
        String::from_utf8(self.bytes(name)?).ok()
    }

    /// The unsaved text, with full paths.
    pub fn full(&self) -> HashMap<PathBuf, String> {
        self.unsaved.iter().map(|(name, text)| (self.dir.join(name), text.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;

    use super::Texts;

    #[test]
    fn saving_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tex");
        std::fs::write(&path, "\u{feff}one\r\ntwo\r\n").unwrap();
        let read = |unsaved: &[&str]| {
            let unsaved = unsaved.iter().map(|text| (path.clone(), (*text).to_owned())).collect::<HashMap<_, _>>();
            Texts::new(dir.path(), unsaved).text(Path::new("a.tex")).unwrap()
        };
        assert_eq!(read(&[]), "one\ntwo\n");
        assert_eq!(read(&["one\ntwo\n"]), read(&[]));
        assert_eq!(read(&["new"]), "new");
    }
}
