//! 源码：先看编辑器里还没存的，没有才读磁盘。

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// 一份文档的源码。换行都当作 `\n`，存盘前后才比得出一样不一样。
#[derive(Debug, Clone, Default)]
pub(crate) struct Texts {
    dir: PathBuf,
    /// 还没存的，路径从主文件的文件夹算起。
    pub unsaved: HashMap<PathBuf, String>,
}

/// 去掉路径里的 `.`。
pub(crate) fn plain(path: &Path) -> PathBuf {
    path.components().filter(|c| *c != Component::CurDir).collect()
}

impl Texts {
    /// 主文件在 `dir` 里；`unsaved` 是完整的路径。不在 `dir` 里的不管。
    pub fn new(dir: &Path, unsaved: HashMap<PathBuf, String>) -> Self {
        let inside = |(path, text): (PathBuf, String)| {
            let name = plain(path.strip_prefix(dir).ok()?);
            Some((name, if text.contains('\r') { text.replace("\r\n", "\n") } else { text }))
        };
        Self { dir: dir.to_owned(), unsaved: unsaved.into_iter().filter_map(inside).collect() }
    }

    /// 不是 UTF-8 的照原样。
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

    /// 不是 UTF-8 的没有。
    pub fn text(&self, name: &Path) -> Option<String> {
        String::from_utf8(self.bytes(name)?).ok()
    }

    /// 没存的，用完整的路径。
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
