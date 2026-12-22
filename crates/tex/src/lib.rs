//! LaTeX：找主文件、调用本机的 `latexmk`、读日志、在源码和 PDF 之间定位。

pub mod build;
pub mod log;
pub mod synctex;
pub mod target;

use std::path::{Component, Path, PathBuf};

/// 去掉路径里的 `.`，相对路径接在 `dir` 后面。
pub fn tidy(dir: &Path, path: &str) -> PathBuf {
    dir.join(path).components().filter(|c| *c != Component::CurDir).collect()
}
