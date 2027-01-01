//! Makes a PDF with the installed TeX and checks the text and links read from it. Skipped if TeX is not installed.

use std::process::Command;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use overglyph_pdf::text::{Entry, PageText, Target};
use overglyph_pdf::{Document, Ready};

const SOURCE: &str = r"\documentclass{article}
\usepackage{hyperref}
\begin{document}
\section{First é}
An efficient office workflow, see Equation~\ref{eq:a} and \href{https://example.com/x}{this page}.

Second paragraph with $x^2 + y_1$ inside.
\newpage
\subsection{Deeper}
\begin{equation}\label{eq:a} a = b \end{equation}
\end{document}";

fn read(bytes: Vec<u8>) -> (Vec<PageText>, Vec<Entry>) {
    let (send, ready) = channel();
    let document = Document::open(bytes, move |r| drop(send.send(r))).unwrap();
    document.want_text();
    let mut pages = vec![PageText::default(); document.pages().len()];
    let mut outline = vec![];
    for _ in 0..=pages.len() {
        match ready.recv_timeout(Duration::from_secs(30)).unwrap() {
            Ready::Text(page, text) => pages[page] = text,
            Ready::Outline(entries) => outline = entries,
            Ready::Image(_) => {}
        }
    }
    (pages, outline)
}

#[test]
fn reads_text_and_links() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.tex"), SOURCE).unwrap();
    for engine in ["lualatex", "pdflatex"] {
        for _ in 0..2 {
            let run = Command::new(engine).args(["-interaction=batchmode", "a.tex"]).current_dir(dir.path()).output();
            if run.is_err() {
                return eprintln!("没有 {engine}，跳过");
            }
        }
        let (pages, outline) = read(std::fs::read(dir.path().join("a.pdf")).unwrap());
        let titles: Vec<_> = outline.iter().map(|e| (e.level, e.title.as_str())).collect();
        assert_eq!(titles, [(0, "First é"), (1, "Deeper")]);
        assert!(matches!(outline[1].target, Some(Target::Page(1, y)) if y < 200.), "{outline:?}");
        let text = pages[0].text();
        assert!(text.contains("An efficient office workflow, see Equation 1 and this page."), "{engine}: {text}");
        assert!(text.contains("\nSecond paragraph with"), "{engine}: {text}");

        let hit = pages[0].find("OFFICE WORK").remove(0);
        assert_eq!(&text[hit.clone()], "office work");
        let areas = pages[0].areas(hit.clone());
        assert!(areas.len() == 1 && areas[0].w > 40. && areas[0].h < 15., "{engine}: {areas:?}");
        let (y, x) = (areas[0].y + 5., areas[0].x);
        assert_eq!(pages[0].between((x + 1., y), (x + areas[0].w - 1., y)), hit, "{engine}");

        let targets: Vec<_> = pages[0].links.iter().map(|(_, target)| target).collect();
        assert!(matches!(targets[0], Target::Page(1, y) if *y > 50. && *y < 200.), "{engine}: {targets:?}");
        assert_eq!(targets[1], &Target::Url("https://example.com/x".into()));
    }
}

#[test]
#[ignore = "量速度：OVERGLYPH_PDF=文件 cargo test --release -- --ignored"]
fn speed() {
    let bytes = std::fs::read(std::env::var("OVERGLYPH_PDF").unwrap()).unwrap();
    let start = Instant::now();
    let (pages, _) = read(bytes);
    let letters: usize = pages.iter().map(|page| page.text().len()).sum();
    println!("{} 页，{letters} 字节，{:?}", pages.len(), start.elapsed());
}
