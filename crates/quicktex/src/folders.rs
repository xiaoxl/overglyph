//! Where TeX looks for the files a document names: the main file's folder, and the places in `TEXINPUTS`.

use std::cell::OnceCell;
use std::path::{Path, PathBuf};

use crate::rc;

/// Look into at most this many folders for a place that ends in `//`.
const MAX_FOLDERS: usize = 2000;

/// The folders for one document, in the order TeX looks at them.
#[derive(Debug, Default)]
pub struct Folders {
    dir: PathBuf,
    places: Vec<String>,
    /// Listing them takes time, and most files are right where they are expected.
    all: OnceCell<Vec<PathBuf>>,
}

impl Folders {
    /// The folders for this main file.
    pub fn of(main: &Path) -> Self {
        let value = rc::var(main, "TEXINPUTS").map(|value| value.to_string_lossy().into_owned()).unwrap_or_default();
        Self::new(main.parent().unwrap_or(Path::new("")), &value)
    }

    fn new(dir: &Path, value: &str) -> Self {
        // TeX's own places hold packages, not the document's files
        let own = |place: &&str| !place.is_empty() && !place.contains(['$', '{', '~']);
        let places = value.split(rc::SEPARATOR).filter(own).map(|place| place.trim_start_matches("!!").to_owned());
        Self { dir: dir.to_owned(), places: places.collect(), all: OnceCell::new() }
    }

    /// Every folder, without duplicates. The main file's own folder is always there.
    pub fn all(&self) -> &[PathBuf] {
        self.all.get_or_init(|| {
            let mut all = vec![];
            for place in &self.places {
                let deep = place.ends_with("//");
                let folder = crate::tidy(&self.dir, place.trim_end_matches('/'));
                if deep { below(&folder, &mut all) } else { all.push(folder) }
            }
            all.push(self.dir.clone());
            let mut seen = std::collections::HashSet::new();
            all.retain(|folder| seen.insert(folder.clone()));
            all
        })
    }

    /// The file that `name` refers to. `exists` tells whether there is such a file. TeX tries the name with the
    /// extension first. If there is none, this is where it would be expected.
    pub fn find(&self, name: &str, extension: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
        let name = name.trim().trim_matches('"');
        let whole = Path::new(name).extension().is_some_and(|x| x == extension);
        let full = if whole { name.to_owned() } else { format!("{name}.{extension}") };
        if !self.places.is_empty() {
            for folder in self.all() {
                for name in [full.as_str(), name] {
                    let path = crate::tidy(folder, name);
                    if exists(&path) {
                        return path;
                    }
                }
            }
        }
        crate::tidy(&self.dir, &full)
    }
}

/// `folder` and everything in it, except what is hidden.
fn below(folder: &Path, all: &mut Vec<PathBuf>) {
    if all.len() >= MAX_FOLDERS || !folder.is_dir() {
        return;
    }
    all.push(folder.to_owned());
    let mut inner: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .collect();
    inner.sort();
    inner.iter().for_each(|folder| below(folder, all));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_where_tex_looks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["tex/deep/one.tex", "tex/two.tex", "two.tex", "flat/three.tex", "flat/in/four.tex"] {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), "").unwrap();
        }
        let find = |value: &str, name: &str| {
            let value = value.replace(':', &rc::SEPARATOR.to_string());
            let found = Folders::new(root, &value).find(name, "tex", Path::is_file);
            found.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")
        };
        assert_eq!(find("./tex//:", "one"), "tex/deep/one.tex");
        assert_eq!(find("./tex//:", "deep/one.tex"), "tex/deep/one.tex");
        assert_eq!(find("./tex//:", "two"), "tex/two.tex");
        assert_eq!(find(".:./tex//:", "two"), "two.tex");
        assert_eq!(find("flat:", "three"), "flat/three.tex");
        assert_eq!(find("flat:", "four"), "four.tex");
        assert_eq!(find("", "./two"), "two.tex");
    }
}
