//! Measures how long drawing takes: `cargo run --release -p quickfolio --example render_speed <file>`

use std::sync::mpsc::channel;
use std::time::Instant;

use quickfolio::{Document, Ready, Want};

fn main() {
    let bytes = std::fs::read(std::env::args().nth(1).expect("a PDF")).unwrap();
    let (mut first, mut all) = (vec![], vec![]);
    for _ in 0..15 {
        let (send, ready) = channel();
        let start = Instant::now();
        let document = Document::open(bytes.clone(), move |r| drop(send.send(r))).unwrap();
        let pages = document.pages().len();
        document.want((0..pages).map(|page| Want { page, width: 1600, part: None, paper: None }).collect());
        let mut images = ready.iter().filter(|ready| matches!(ready, Ready::Image(_)));
        images.next();
        first.push(start.elapsed());
        assert_eq!(images.take(pages - 1).count(), pages - 1);
        all.push(start.elapsed());
    }
    first.sort();
    all.sort();
    println!("first page {:.1?}, all pages {:.1?}", first[7], all[7]);
}
