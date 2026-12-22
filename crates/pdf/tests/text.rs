//! 用本机的 TeX 做一份 PDF，检查读出来的文字和链接。没有装 TeX 时跳过。

use std::process::Command;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use triscript_pdf::text::{PageText, Target};
use triscript_pdf::{Document, Ready};

const SOURCE: &str = r"\documentclass{article}
\usepackage{hyperref}
\begin{document}
An efficient office workflow, see Equation~\ref{eq:a} and \href{https://example.com/x}{this page}.

Second paragraph with $x^2 + y_1$ inside.
\newpage
\begin{equation}\label{eq:a} a = b \end{equation}
\end{document}";

fn read(bytes: Vec<u8>) -> Vec<PageText> {
    let (send, ready) = channel();
    let document = Document::open(bytes, move |r| drop(send.send(r))).unwrap();
    document.want_text();
    let mut pages = vec![PageText::default(); document.pages().len()];
    for _ in 0..pages.len() {
        if let Ready::Text(page, text) = ready.recv_timeout(Duration::from_secs(30)).unwrap() {
            pages[page] = text;
        }
    }
    pages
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
        let pages = read(std::fs::read(dir.path().join("a.pdf")).unwrap());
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
#[ignore = "量速度：TRISCRIPT_PDF=文件 cargo test --release -- --ignored"]
fn speed() {
    let bytes = std::fs::read(std::env::var("TRISCRIPT_PDF").unwrap()).unwrap();
    let start = Instant::now();
    let pages = read(bytes);
    let letters: usize = pages.iter().map(|page| page.text().len()).sum();
    println!("{} 页，{letters} 字节，{:?}", pages.len(), start.elapsed());
}
