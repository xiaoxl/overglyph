//! The mapping between a PDF made by Quarto and the `.qmd`.
//!
//! The PDF is typeset from an intermediate `.tex`, and SyncTeX records lines of the `.tex`. The two texts are mostly
//! the same, so aligning their words tells which lines of the `.qmd` each line of the `.tex` comes from.

pub mod parts;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp};

use crate::synctex::{Origin, SyncTex};
use parts::Parts;

/// Which Quarto project the file belongs to: looks upwards for the nearest `_quarto.yml`.
pub fn project(file: &Path) -> Option<(PathBuf, PathBuf)> {
    file.ancestors().skip(1).find_map(|folder| {
        let config = ["_quarto.yml", "_quarto.yaml"].map(|name| folder.join(name)).into_iter().find(|p| p.is_file())?;
        Some((folder.to_owned(), config))
    })
}

/// Reads the SyncTeX next to `tex` and converts it to line numbers in `input` and the files it includes.
pub fn sync(input: &Path, tex: &Path) -> Option<SyncTex> {
    let read = |path: &Path| std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let parts = Parts::new(input, &read(input)?);
    sync_texts(tex, &parts, tex, &align(&parts.text, &read(tex)?))
}

/// Reads the SyncTeX next to `made`, which came from `tex`; `lines` is the result of [`align`] for the whole text of `parts`.
pub fn sync_texts(made: &Path, parts: &Parts, tex: &Path, lines: &[Origin]) -> Option<SyncTex> {
    let found = SyncTex::open(made).ok()??;
    let files: Vec<_> = parts.files().collect();
    let origin = |line| lines.get(line as usize).cloned().unwrap_or_default();
    Some(found.redirect(tex, &files, origin, |line| parts.origin(line)))
}

/// For each line of a generated `.tex`, where it comes from. [`sync`] does the same in one step; this is for when the
/// SyncTeX is read elsewhere, where the files can't be.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Map {
    /// The document and the files it includes.
    pub files: Vec<PathBuf>,
    /// The line of the `.tex`, the file and the line in it. Lines count from 1. Sorted.
    pub exact: Vec<[u32; 3]>,
    /// The same for the nearest line, at most one for each line of the `.tex`.
    pub near: Vec<[u32; 3]>,
}

impl Map {
    /// Reads the document `input` and the `.tex` made from it.
    pub fn new(input: &Path, tex: &Path) -> Option<Self> {
        let read = |path: &Path| std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        let parts = Parts::new(input, &read(input)?);
        let lines = align(&parts.text, &read(tex)?);
        Some(Self::of(&parts, &lines))
    }

    /// `lines` is the result of [`align`] for the whole text of `parts`.
    pub fn of(parts: &Parts, lines: &[Origin]) -> Self {
        let mut map = Map { files: parts.files().map(Path::to_owned).collect(), ..Map::default() };
        for (origin, number) in lines.iter().zip(0..) {
            let place = |line| parts.origin(line).map(|(part, line)| [number, part, line]);
            map.exact.extend(origin.lines.iter().filter_map(|line| place(*line)));
            map.near.extend(origin.near.and_then(place));
        }
        map
    }

    /// Converts SyncTeX, in which the `.tex` is called `tex`, to lines of [`files`](Self::files).
    pub fn apply(&self, sync: SyncTex, tex: &Path) -> SyncTex {
        // `redirect` asks in two steps; the places are numbered in between
        let places: Vec<_> = self.exact.iter().chain(&self.near).collect();
        let of = |list: &[[u32; 3]], line: u32, first: usize| {
            let from = list.partition_point(|entry| entry[0] < line);
            let to = list.partition_point(|entry| entry[0] <= line);
            ((first + from) as u32..(first + to) as u32).collect::<Vec<_>>()
        };
        let origin = |line| Origin {
            lines: of(&self.exact, line, 0),
            near: of(&self.near, line, self.exact.len()).first().copied(),
        };
        let files: Vec<_> = self.files.iter().map(PathBuf::as_path).collect();
        sync.redirect(tex, &files, origin, |at| places.get(at as usize).map(|entry| (entry[1], entry[2])))
    }
}

/// The words and the line each is on, counting from 1.
fn words(text: &str, skip: usize) -> (Vec<&str>, Vec<u32>) {
    let (mut words, mut lines) = (vec![], vec![]);
    for (i, line) in text.lines().enumerate().skip(skip) {
        // There are no spaces between Chinese characters, so each one counts as a word
        let mut start = None;
        for (at, c) in line.char_indices().chain([(line.len(), ' ')]) {
            let wide = c as u32 >= 0x2e80 && c.is_alphanumeric();
            let part = c.is_alphanumeric() && !wide;
            if !part && let Some(start) = start.take() {
                words.push(&line[start..at]);
                lines.push(i as u32 + 1);
            }
            if wide {
                words.push(&line[at..at + c.len_utf8()]);
                lines.push(i as u32 + 1);
            } else if part && start.is_none() {
                start = Some(at);
            }
        }
    }
    (words, lines)
}

/// Which lines of `qmd` each line of `tex` comes from (counting from 1; entry 0 is unused).
pub fn align(qmd: &str, tex: &str) -> Vec<Origin> {
    let head = if qmd.starts_with("---") {
        qmd.lines().skip(1).position(|line| matches!(line.trim_end(), "---" | "...")).map_or(0, |n| n + 2)
    } else {
        0
    };
    let body = tex.lines().position(|line| line.trim_start().starts_with("\\begin{document}")).map_or(0, |n| n + 1);
    let ((old, old_lines), (new, new_lines)) = (words(qmd, head), words(tex, body));
    let limit = Instant::now() + Duration::from_secs(3);
    let mut found = vec![Origin::default(); tex.lines().count() + 1];
    for op in similar::capture_diff_slices_deadline(Algorithm::Patience, &old, &new, Some(limit)) {
        if let DiffOp::Equal { old_index, new_index, len } = op {
            for i in 0..len {
                found[new_lines[new_index + i] as usize].lines.push(old_lines[old_index + i]);
            }
        }
    }
    // Lines such as `\end{equation}` don't exist in the `.qmd` and count towards the line before; `\begin{equation}`
    // counts towards the one after
    let mut last = None;
    for origin in &mut found[body..] {
        origin.lines.dedup();
        last = origin.lines.last().copied().or(last);
        origin.near = last;
    }
    let mut next = None;
    let tex: Vec<_> = tex.lines().collect();
    for (origin, line) in found[1..].iter_mut().zip(tex).skip(body).rev() {
        next = origin.lines.first().copied().or(next);
        if line.trim_start().starts_with("\\begin") {
            origin.near = next.or(origin.near);
        } else if line.starts_with("\\end{document}") {
            // Only the number of the last page is made there
            origin.near = None;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_belongs_to_nothing() {
        let found = align("One\n\nLast\n", "\\begin{document}\nOne\n\nLast\n\n\\end{document}\n");
        assert_eq!((&found[4].lines[..], found[5].near, &found[6]), (&[3][..], Some(3), &Origin::default()));
    }

    #[test]
    fn a_map_gives_the_same_as_reading_it_here() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let (qmd, tex) = (path("a.qmd"), path("a.tex"));
        std::fs::write(&qmd, "---\ntitle: One\n---\n\nFirst words.\n\n{{< include b.qmd >}}\n").unwrap();
        std::fs::write(path("b.qmd"), "Included here.\n").unwrap();
        let lines = "\\title{One}\n\\begin{document}\nFirst words.\n\nIncluded here.\n\n\\end{document}\n";
        std::fs::write(&tex, lines).unwrap();
        let line =
            |number: u32, y: u32| format!("(1,{number}:657817,{y}:6578176,657817,0\ng1,{number}:1315635,{y}\n)\n");
        let data = format!(
            "SyncTeX Version:1\nInput:1:{}\nOutput:pdf\nContent:\n{{1\n[1,9:0,6578176:13156352,6578176,0\n{}{}{}]\n}}1\n",
            tex.display(),
            line(3, 1_315_635),
            line(5, 3_289_088),
            line(6, 5_000_000),
        );
        std::fs::write(path("a.synctex"), &data).unwrap();
        let here = sync(&qmd, &tex).unwrap();
        let map = Map::new(&qmd, &tex).unwrap();
        let there = map.apply(SyncTex::from_bytes(data.as_bytes(), Path::new("")).unwrap(), &tex);
        for (file, line) in [(&qmd, 5), (&path("b.qmd"), 1)] {
            let spots = here.lines(file, line..=line);
            assert!(!spots.is_empty(), "{file:?}");
            assert_eq!(spots, there.lines(file, line..=line));
        }
        assert_eq!(here.lines(&path("b.qmd"), 1..=1).len(), 2, "the line after it has nothing closer");
    }

    #[test]
    fn aligns_the_two_sources() {
        let qmd = "---\ntitle: Same words here\n---\n\n## One {#sec-one}\n\nSame words here, see @eq-a.\nMore 汉字 text.\n\n$$\nx^2 = \\alpha\n$$ {#eq-a}\n\nLast.\n";
        let tex = "\\title{Same words here}\n\\begin{document}\n\\section{One}\\label{sec-one}\n\nSame words\nhere, see \\ref{eq-a}. More\n汉字 text.\n\n\\begin{equation}\\label{eq-a}\nx^2 = \\alpha\n\\end{equation}\n\nLast.\n\\end{document}\n";
        let lines = align(qmd, tex);
        assert_eq!(lines[1], Origin::default());
        assert_eq!((&*lines[9].lines, lines[9].near), (&[][..], Some(11)));
        assert_eq!(lines[3].lines, [5]);
        assert_eq!(lines[5].lines, [7]);
        assert_eq!(lines[6].lines, [7, 8]);
        assert_eq!(lines[7].lines, [8]);
        assert_eq!(lines[10].lines, [11]);
        assert_eq!(lines[13].lines, [14]);
    }
}
