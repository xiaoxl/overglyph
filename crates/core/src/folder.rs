//! Lists the contents of a folder, for the file tree.

use std::cmp::Reverse;
use std::io;
use std::path::{Path, PathBuf};

/// An entry in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The name.
    pub name: String,
    /// The full path.
    pub path: PathBuf,
    /// Whether it is a folder (including links to folders).
    pub is_dir: bool,
}

/// One level of contents: folders first, then by name, ignoring case. Leaves out the internal folders of version
/// control.
pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| {
            let path = e.path();
            Entry { name: e.file_name().to_string_lossy().into_owned(), is_dir: path.is_dir(), path }
        })
        .filter(|e| !matches!(e.name.as_str(), ".git" | ".hg" | ".svn" | ".quarto" | ".quicktex" | ".DS_Store"))
        .collect();
    entries.sort_by_cached_key(|e| (Reverse(e.is_dir), e.name.to_lowercase(), e.name.clone()));
    Ok(entries)
}

/// Copies a file into a folder and returns the location of the new file. If the name is taken, adds a number instead of
/// overwriting.
pub fn copy_into(file: &Path, dir: &Path) -> io::Result<PathBuf> {
    let name = |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().to_os_string();
    for n in 1u32.. {
        let mut new = name(file.file_stem());
        if n > 1 {
            new.push(format!("-{n}"));
        }
        if file.extension().is_some() {
            new.push(".");
            new.push(name(file.extension()));
        }
        let target = dir.join(new);
        // Claim the name first; if it is taken, try another
        let mut to = match std::fs::File::create_new(&target) {
            Ok(to) => to,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let copied = std::fs::File::open(file).and_then(|mut from| io::copy(&mut from, &mut to));
        if let Err(e) = copied {
            // Don't leave a partial file behind
            drop(to);
            let _ = std::fs::remove_file(&target);
            return Err(e);
        }
        return Ok(target);
    }
    unreachable!("there is always an unused number")
}

/// Whether it can be used as a file name. Follows the Windows rules, so the file can be opened there too.
pub fn valid_name(name: &str) -> bool {
    let odd = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    !name.is_empty() && !name.contains(odd) && !name.ends_with(['.', ' ']) && !name.starts_with(' ')
}

/// Creates an empty file or a folder. Fails if the name is taken, without overwriting.
pub fn create(path: &Path, is_dir: bool) -> io::Result<()> {
    if is_dir { std::fs::create_dir(path) } else { std::fs::File::create_new(path).map(drop) }
}

/// Renames. Fails if the name is taken, without overwriting; changing only the case is allowed.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let same = || Some(from.canonicalize().ok()? == to.canonicalize().ok()?);
    if to.symlink_metadata().is_ok() && same() != Some(true) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.b.tex"), dir.path().join("项目"));
        std::fs::create_dir(&to).unwrap();
        std::fs::write(&from, "新").unwrap();
        std::fs::write(to.join("a.b.tex"), "旧").unwrap();
        assert_eq!(copy_into(&from, &to).unwrap(), to.join("a.b-2.tex"));
        assert_eq!(copy_into(&from, &to).unwrap(), to.join("a.b-3.tex"));
        assert_eq!(std::fs::read_to_string(to.join("a.b.tex")).unwrap(), "旧");
        assert_eq!(std::fs::read_to_string(to.join("a.b-2.tex")).unwrap(), "新");
        assert!(copy_into(&dir.path().join("没有.tex"), &to).is_err());
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 3);
    }

    #[test]
    fn creates_and_renames_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        create(&path("a"), true).unwrap();
        create(&path("a/x.md"), false).unwrap();
        create(&path("b"), false).unwrap();
        assert!(create(&path("b"), false).is_err() && create(&path("a"), true).is_err());
        assert!(rename(&path("a"), &path("b")).is_err());
        rename(&path("a"), &path("c")).unwrap();
        assert!(path("c/x.md").is_file() && !path("a").exists());
        assert!(valid_name("图 1.tex") && valid_name(".latexmkrc"));
        for name in ["", ".", "..", "a/b", "a\\b", "a:b", "a ", "a?"] {
            assert!(!valid_name(name), "{name}");
        }
    }

    #[test]
    fn folders_come_first() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["Zeta", ".git"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
        }
        for f in ["b.tex", "A.md", "论文.tex"] {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        let names: Vec<_> = list(dir.path()).unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Zeta", "A.md", "b.tex", "论文.tex"]);
    }
}
