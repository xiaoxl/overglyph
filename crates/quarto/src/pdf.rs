//! 渲染 PDF 时顺便得到它和 `.qmd` 的对应关系。
//!
//! PDF 是从中间的 `.tex` 排出来的，SyncTeX 记的是 `.tex` 的行。
//! 两份文字基本一样，把其中的词对齐，就知道 `.tex` 的每一行来自 `.qmd` 的哪几行。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use overglyph_tex::synctex::{Origin, SyncTex};
use similar::{Algorithm, DiffOp};

/// 这种格式是不是经过 LaTeX 做成 PDF。扩展的格式写成 `期刊-pdf`。
pub fn is_pdf(format: &str) -> bool {
    let name = format.split('+').next().unwrap_or_default();
    matches!(name.rsplit('-').next(), Some("pdf" | "beamer"))
}

/// 渲染 `input` 时，中间的 `.tex` 写在哪里。TeX 不喜欢的字符 Quarto 会换成 `-`。
pub(crate) fn tex_file(input: &Path, format: &str) -> PathBuf {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    let variant = format.find('+').map_or("", |at| &format[at..]);
    let name = format!("{stem}{variant}")
        .replace([' ', '<', '>', '(', ')', '|', '\\', ':', '&', ';', '#', '?', '*', '\'', '/'], "-");
    input.with_file_name(name + ".tex")
}

/// 这个 `.tex` 是 Quarto 生成的，不是人写的。
pub(crate) fn generated(tex: &Path) -> bool {
    std::fs::read(tex).is_ok_and(|bytes| {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4000)]);
        head.contains("% Options for packages loaded elsewhere")
    })
}

/// 文档指定了不是 LaTeX 的引擎，就没有 SyncTeX。
pub(crate) fn uses_latex(text: &str) -> bool {
    let engine = text.lines().find_map(|line| line.trim_start().strip_prefix("pdf-engine:"));
    engine.is_none_or(|engine| engine.contains("latex"))
}

/// 读 `tex` 旁边的 SyncTeX，换成 `input` 的行号。
pub(crate) fn sync(input: &Path, tex: &Path) -> Option<SyncTex> {
    let read = |path: &Path| std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    sync_texts(tex, input, tex, &align(&read(input)?, &read(tex)?))
}

/// 读 `made` 旁边的 SyncTeX，它是从 `tex` 来的；`lines` 是 [`align`] 的结果。
pub(crate) fn sync_texts(made: &Path, input: &Path, tex: &Path, lines: &[Origin]) -> Option<SyncTex> {
    let found = SyncTex::open(made).ok()??;
    Some(found.redirect(tex, input, |line| lines.get(line as usize).cloned().unwrap_or_default()))
}

/// 词和它在第几行，行号从 1 开始。
fn words(text: &str, skip: usize) -> (Vec<&str>, Vec<u32>) {
    let (mut words, mut lines) = (vec![], vec![]);
    for (i, line) in text.lines().enumerate().skip(skip) {
        // 汉字之间没有空格，一个字算一个词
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

/// `tex` 的每一行（从 1 开始，第 0 个不用）来自 `qmd` 的哪些行。
pub(crate) fn align(qmd: &str, tex: &str) -> Vec<Origin> {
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
    // `\end{equation}` 这样的行在 `.qmd` 里没有，算前面那一行的；`\begin{equation}` 算后面的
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
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn knows_formats_and_engines() {
        assert!(is_pdf("pdf") && is_pdf("acm-pdf") && is_pdf("beamer") && !is_pdf("html") && !is_pdf("typst"));
        assert!(uses_latex("format: pdf") && uses_latex("    pdf-engine: lualatex"));
        assert!(!uses_latex("pdf-engine: typst"));
        assert_eq!(tex_file(Path::new("d/中 (1)_x.qmd"), "pdf"), Path::new("d/中--1-_x.tex"));
    }
}
