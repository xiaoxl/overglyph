//! Reads and writes the user's documents: detects encoding and line endings, writes them back the same way, and notices
//! when another program changed a file.
//!
//! Text in memory is always UTF-8 with `\n` line endings; saving converts it back to how the file was written.

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::Path;
use std::time::SystemTime;

use encoding_rs::GB18030;
use serde::{Deserialize, Serialize};

/// Files larger than this are not opened: the editor would be slow, and it is most likely not a document.
pub const MAX_BYTES: u64 = 64 << 20;

const BOM: &[u8] = b"\xef\xbb\xbf";

/// A file's encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    /// UTF-8 without a BOM.
    #[default]
    Utf8,
    /// UTF-8 with a BOM at the start.
    Utf8Bom,
    /// GBK. It is actually read and written as its superset GB18030, so any character can be saved.
    Gbk,
}

impl Encoding {
    /// The name shown to the user.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 BOM",
            Encoding::Gbk => "GBK",
        }
    }
}

/// How a file is written on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Format {
    /// The encoding.
    pub encoding: Encoding,
    /// Whether line endings are `\r\n`.
    pub crlf: bool,
}

impl Default for Format {
    /// A new file: UTF-8, with the system's usual line endings.
    fn default() -> Self {
        Format { encoding: Encoding::Utf8, crlf: cfg!(windows) }
    }
}

/// What the file looked like when last read or written, used to tell whether it was changed since.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    len: u64,
    hash: u64,
    /// Only saves reading the file once more, so it is not written to the recovery file.
    #[serde(skip)]
    modified: Option<SystemTime>,
}

impl Stamp {
    fn new(bytes: &[u8], modified: Option<SystemTime>) -> Stamp {
        Stamp { len: bytes.len() as u64, hash: hash(bytes), modified }
    }
}

/// This value is also stored in the recovery file; the algorithm may change with the Rust version, and the worst
/// outcome is asking the user once more, never losing content.
fn hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// A file that was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    /// The content, with `\n` line endings.
    pub text: String,
    /// The original encoding and line endings.
    pub format: Format,
    /// What the file looked like when it was read.
    pub stamp: Stamp,
    /// Both kinds of line endings are mixed. Saving unifies them to the more common one, so the user should be told.
    pub mixed_newlines: bool,
}

/// Why a file can't be opened.
#[derive(Debug)]
pub enum LoadError {
    /// Can't be read.
    Io(io::Error),
    /// Larger than [`MAX_BYTES`].
    TooLarge,
    /// Not text, or an unknown encoding. If it were opened anyway, saving would damage the file.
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

/// Reads a file.
pub fn load(path: &Path) -> Result<Loaded, LoadError> {
    // Record the time before reading: if the file is changed during the read, the next check notices a different time.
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

/// Content that is not on disk, such as an earlier version. Line endings become `\n`; `None` when it is not text.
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
    // Many other encodings can also be "decoded" into garbage, so writing it back must also give exactly the same
    // bytes.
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

/// Saves. If it fails midway, the original file is not affected.
pub fn save(path: &Path, text: &str, format: Format) -> io::Result<Stamp> {
    let bytes = encode(text, format);
    host::files::write_atomic(path, &bytes)?;
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    Ok(Stamp::new(&bytes, modified))
}

/// The file compared with when it was last read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Unchanged.
    Same,
    /// The content changed.
    Modified,
    /// The file is gone.
    Deleted,
}

/// Whether another program changed the file. If only the time changed and not the content, it counts as unchanged.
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

        // The recovery file has no time, so the content has to decide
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
