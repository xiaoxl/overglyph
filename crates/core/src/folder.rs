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
        .filter(|e| !matches!(e.name.as_str(), ".git" | ".hg" | ".svn" | ".DS_Store"))
        .collect();
    entries.sort_by_cached_key(|e| (Reverse(e.is_dir), e.name.to_lowercase(), e.name.clone()));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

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
