//! 读写用户的文档：识别编码和换行，按原样写回；发现文件被别的程序改过。
//!
//! 内存里的文本一律是 UTF-8、`\n` 换行，保存时再换回文件原来的写法。

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::Path;
use std::time::SystemTime;

use encoding_rs::GB18030;
use serde::{Deserialize, Serialize};

/// 超过这个大小就不打开：编辑器会很慢，多半也不是文档。
pub const MAX_BYTES: u64 = 64 << 20;

const BOM: &[u8] = b"\xef\xbb\xbf";

/// 文件的编码。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    /// UTF-8，没有 BOM。
    #[default]
    Utf8,
    /// 开头带 BOM 的 UTF-8。
    Utf8Bom,
    /// GBK。实际按它的超集 GB18030 读写，所以什么字都存得进去。
    Gbk,
}

impl Encoding {
    /// 显示给用户的名字。
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 BOM",
            Encoding::Gbk => "GBK",
        }
    }
}

/// 文件在磁盘上的写法。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Format {
    /// 编码。
    pub encoding: Encoding,
    /// 换行是不是 `\r\n`。
    pub crlf: bool,
}

impl Default for Format {
    /// 新文件：UTF-8，换行按系统习惯。
    fn default() -> Self {
        Format { encoding: Encoding::Utf8, crlf: cfg!(windows) }
    }
}

/// 上次读写时文件的样子，用来判断后来有没有被改过。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    len: u64,
    hash: u64,
    /// 只是为了少读一次文件，不写进恢复文件。
    #[serde(skip)]
    modified: Option<SystemTime>,
}

impl Stamp {
    fn new(bytes: &[u8], modified: Option<SystemTime>) -> Stamp {
        Stamp { len: bytes.len() as u64, hash: hash(bytes), modified }
    }
}

/// 恢复文件里也会存这个值；换了 Rust 版本算法可能变，最坏的结果是多问用户一次，不会丢内容。
fn hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// 读到的文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    /// 内容，`\n` 换行。
    pub text: String,
    /// 原来的编码和换行。
    pub format: Format,
    /// 读的时候文件的样子。
    pub stamp: Stamp,
    /// 两种换行混用。保存时会统一成较多的那种，应该告诉用户。
    pub mixed_newlines: bool,
}

/// 文件为什么打不开。
#[derive(Debug)]
pub enum LoadError {
    /// 读不了。
    Io(io::Error),
    /// 超过 [`MAX_BYTES`]。
    TooLarge,
    /// 不是文本，或者编码不认识。硬要打开的话，保存时会弄坏文件。
    NotText,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(e) => e.fmt(f),
            LoadError::TooLarge => f.write_str("file too large"),
            LoadError::NotText => f.write_str("not a text file"),
        }
    }
}

impl std::error::Error for LoadError {}

/// 读一个文件。
pub fn load(path: &Path) -> Result<Loaded, LoadError> {
    // 先记时间再读：读的途中被改的话，下次检查会发现时间不同。
    let meta = std::fs::metadata(path).map_err(LoadError::Io)?;
    if meta.len() > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let bytes = std::fs::read(path).map_err(LoadError::Io)?;
    let (text, encoding) = decode(&bytes).ok_or(LoadError::NotText)?;
    let all = text.matches('\n').count();
    let crlf = text.matches("\r\n").count();
    let lf = all - crlf;
    let format = Format { encoding, crlf: if all == 0 { Format::default().crlf } else { crlf > lf } };
    Ok(Loaded {
        text: if crlf > 0 { text.replace("\r\n", "\n") } else { text },
        format,
        stamp: Stamp::new(&bytes, meta.modified().ok()),
        mixed_newlines: crlf > 0 && lf > 0,
    })
}

/// 不在磁盘上的内容，例如以前的版本。换行统一成 `\n`；不是文本时是 `None`。
pub fn text(bytes: &[u8]) -> Option<String> {
    (bytes.len() as u64 <= MAX_BYTES).then(|| decode(bytes))?.map(|(text, _)| text.replace("\r\n", "\n"))
}

fn decode(bytes: &[u8]) -> Option<(String, Encoding)> {
    if bytes.contains(&0) {
        return None;
    }
    if let Some(rest) = bytes.strip_prefix(BOM) {
        return Some((String::from_utf8(rest.to_vec()).ok()?, Encoding::Utf8Bom));
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some((text.to_owned(), Encoding::Utf8));
    }
    // 很多别的编码也能“解码”成一串乱字，所以还要求写回去和原来一个字节都不差。
    let (text, bad) = GB18030.decode_without_bom_handling(bytes);
    (!bad && *GB18030.encode(&text).0 == *bytes).then(|| (text.into_owned(), Encoding::Gbk))
}

fn encode(text: &str, format: Format) -> Vec<u8> {
    let text = if format.crlf { text.replace('\n', "\r\n") } else { text.to_owned() };
    match format.encoding {
        Encoding::Utf8 => text.into_bytes(),
        Encoding::Utf8Bom => [BOM, text.as_bytes()].concat(),
        Encoding::Gbk => GB18030.encode(&text).0.into_owned(),
    }
}

/// 保存。中途失败时原来的文件不受影响。
pub fn save(path: &Path, text: &str, format: Format) -> io::Result<Stamp> {
    let bytes = encode(text, format);
    host::files::write_atomic(path, &bytes)?;
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    Ok(Stamp::new(&bytes, modified))
}

/// 文件和上次读写时相比。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// 没有变。
    Same,
    /// 内容变了。
    Modified,
    /// 文件不在了。
    Deleted,
}

/// 文件有没有被别的程序改过。只改了时间、内容没变，算没有变。
pub fn changed(path: &Path, stamp: &Stamp) -> io::Result<Change> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Change::Deleted),
        Err(e) => return Err(e),
    };
    if meta.len() != stamp.len {
        return Ok(Change::Modified);
    }
    if stamp.modified.is_some() && meta.modified().ok() == stamp.modified {
        return Ok(Change::Same);
    }
    Ok(if hash(&std::fs::read(path)?) == stamp.hash { Change::Same } else { Change::Modified })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(bytes: &[u8]) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tex");
        std::fs::write(&path, bytes).unwrap();
        let loaded = load(&path).unwrap();
        save(&path, &loaded.text, loaded.format).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "不改内容时保存，一个字节都不能变");
        loaded
    }

    #[test]
    fn unchanged_files_are_written_back_byte_for_byte() {
        let gbk = GB18030.encode("中文论文\r\n第二行\r\n").0.into_owned();
        for (bytes, encoding, crlf) in [
            ("中文\n第二行\n".as_bytes().to_vec(), Encoding::Utf8, false),
            ("中文\r\n第二行".as_bytes().to_vec(), Encoding::Utf8, true),
            ("\u{feff}中文\n".as_bytes().to_vec(), Encoding::Utf8Bom, false),
            (gbk, Encoding::Gbk, true),
        ] {
            let l = round_trip(&bytes);
            assert_eq!(l.format, Format { encoding, crlf });
            assert!(!l.text.contains('\r') && l.text.contains("中文"));
            assert!(!l.mixed_newlines);
        }
        round_trip(b"");
        round_trip(b"old mac\rnewline\r");
    }

    #[test]
    fn mixed_newlines_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        std::fs::write(&path, "a\r\nb\r\nc\n").unwrap();
        let l = load(&path).unwrap();
        assert!(l.mixed_newlines && l.format.crlf);
        assert_eq!(l.text, "a\nb\nc\n");
    }

    #[test]
    fn files_that_would_be_corrupted_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        for bytes in [&b"\x89PNG\r\n\x1a\n\0\0"[..], b"caf\xe9\n", b"\xff\xfeh\0i\0", b"\xef\xbb\xbf\xff"] {
            std::fs::write(&path, bytes).unwrap();
            assert!(matches!(load(&path), Err(LoadError::NotText)), "{bytes:?}");
        }
        assert!(matches!(load(&dir.path().join("no")), Err(LoadError::Io(_))));
    }

    #[test]
    fn characters_outside_gbk_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tex");
        let format = Format { encoding: Encoding::Gbk, crlf: false };
        save(&path, "中文 😀 é\n", format).unwrap();
        let l = load(&path).unwrap();
        assert_eq!((l.text.as_str(), l.format), ("中文 😀 é\n", format));
    }

    #[test]
    fn notices_changes_by_other_programs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        let stamp = save(&path, "one", Format::default()).unwrap();
        assert_eq!(changed(&path, &stamp).unwrap(), Change::Same);

        // 恢复文件里没有时间，要靠内容判断
        let old = Stamp { modified: None, ..stamp };
        assert_eq!(changed(&path, &old).unwrap(), Change::Same);
        std::fs::write(&path, "two").unwrap();
        assert_eq!(changed(&path, &old).unwrap(), Change::Modified);
        std::fs::write(&path, "longer").unwrap();
        assert_eq!(changed(&path, &stamp).unwrap(), Change::Modified);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(changed(&path, &stamp).unwrap(), Change::Deleted);
    }
}
