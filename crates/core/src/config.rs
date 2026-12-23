//! 项目自己的设置：项目文件夹里的 `.overglyph.toml`。可以和项目一起分享，所以只放和电脑无关的选择。

use std::io;
use std::path::Path;

use toml_edit::{DocumentMut, Item, value};

/// 文件名。
pub const NAME: &str = ".overglyph.toml";

/// 项目用哪一套 Python 和 R；空的是自动找。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// 环境的文件夹，或者 `conda:名字`。
    pub python: String,
    /// R 的版本、安装文件夹或程序。
    pub r: String,
}

/// 可以改的一项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// 见 [`Config::python`]。
    Python,
    /// 见 [`Config::r`]。
    R,
}

impl Key {
    fn name(self) -> &'static str {
        match self {
            Key::Python => "python",
            Key::R => "r",
        }
    }
}

fn text(folder: &Path) -> io::Result<String> {
    match std::fs::read_to_string(folder.join(NAME)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        // Windows 的记事本会在开头加这个
        text => text.map(|text| text.trim_start_matches('\u{feff}').to_owned()),
    }
}

fn parse(text: &str) -> io::Result<DocumentMut> {
    text.parse().map_err(|e: toml_edit::TomlError| io::Error::new(io::ErrorKind::InvalidData, e.message().to_owned()))
}

/// 读项目的设置；没有这个文件就全是自动。
pub fn read(folder: &Path) -> io::Result<Config> {
    let document = parse(&text(folder)?)?;
    let get = |key: Key| match document.get(key.name()) {
        None => Ok(String::new()),
        Some(item) => item
            .as_str()
            .map(|text| text.trim().to_owned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("{} = \"...\"", key.name()))),
    };
    Ok(Config { python: get(Key::Python)?, r: get(Key::R)? })
}

/// 改一项，别的内容和注释不动；空的是去掉它。文件里没有别的了就删掉文件。
pub fn set(folder: &Path, key: Key, chosen: &str) -> io::Result<()> {
    let mut document = parse(&text(folder)?)?;
    let path = folder.join(NAME);
    if chosen.is_empty() {
        document.remove(key.name());
        if document.to_string().trim().is_empty() {
            return match std::fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
    } else if let Some(Item::Value(old)) = document.get_mut(key.name()) {
        let decor = old.decor().clone();
        *old = chosen.into();
        *old.decor_mut() = decor;
    } else {
        document.insert(key.name(), value(chosen));
    }
    std::fs::write(path, document.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_the_user_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, path) = (dir.path(), dir.path().join(NAME));
        assert_eq!(read(folder).unwrap(), Config::default());
        set(folder, Key::Python, "").unwrap();
        assert!(!path.exists());

        set(folder, Key::Python, "conda:stats").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "python = \"conda:stats\"\n");
        std::fs::write(&path, "\u{feff}# 我的\npython = \"a\" # 说明\n[x]\ny = 1\n").unwrap();
        set(folder, Key::Python, ".venv").unwrap();
        set(folder, Key::R, "4.6.2").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# 我的\npython = \".venv\" # 说明\n") && text.contains("[x]\ny = 1"), "{text}");
        assert_eq!(read(folder).unwrap(), Config { python: ".venv".into(), r: "4.6.2".into() });

        std::fs::write(&path, "r = \"4.6.2\"\n").unwrap();
        set(folder, Key::R, "").unwrap();
        assert!(!path.exists(), "空的文件不留下");
        for bad in ["python = 3\n", "python = .venv\n"] {
            std::fs::write(&path, bad).unwrap();
            assert!(read(folder).is_err());
        }
    }
}
