//! 列出文件夹里的内容，给文件树用。

use std::cmp::Reverse;
use std::io;
use std::path::{Path, PathBuf};

/// 文件夹里的一项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// 名字。
    pub name: String,
    /// 完整路径。
    pub path: PathBuf,
    /// 是不是文件夹（包括指向文件夹的链接）。
    pub is_dir: bool,
}

/// 一层内容：文件夹在前，再按名字排，不分大小写。不含版本管理的内部文件夹。
pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| {
            let path = e.path();
            Entry { name: e.file_name().to_string_lossy().into_owned(), is_dir: path.is_dir(), path }
        })
        .filter(|e| !matches!(e.name.as_str(), ".git" | ".hg" | ".svn" | ".quarto" | ".DS_Store"))
        .collect();
    entries.sort_by_cached_key(|e| (Reverse(e.is_dir), e.name.to_lowercase(), e.name.clone()));
    Ok(entries)
}

/// 把文件复制到文件夹里，返回新文件的位置。已经有同名文件时加编号，不覆盖。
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
        // 先占住名字，占不到就换一个
        let mut to = match std::fs::File::create_new(&target) {
            Ok(to) => to,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let copied = std::fs::File::open(file).and_then(|mut from| io::copy(&mut from, &mut to));
        if let Err(e) = copied {
            // 不留下只有一半的文件
            drop(to);
            let _ = std::fs::remove_file(&target);
            return Err(e);
        }
        return Ok(target);
    }
    unreachable!("总有没用过的编号")
}

/// 能不能用作文件名。按 Windows 的规定，免得到了那边打不开。
pub fn valid_name(name: &str) -> bool {
    let odd = |c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c);
    !name.is_empty() && !name.contains(odd) && !name.ends_with(['.', ' ']) && !name.starts_with(' ')
}

/// 新建空文件或文件夹。已经有同名的就出错，不覆盖。
pub fn create(path: &Path, is_dir: bool) -> io::Result<()> {
    if is_dir { std::fs::create_dir(path) } else { std::fs::File::create_new(path).map(drop) }
}

/// 改名。已经有同名的就出错，不覆盖；只改大小写是可以的。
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
