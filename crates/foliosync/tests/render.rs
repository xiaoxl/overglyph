//! Checks rendering with a handwritten PDF.

use std::sync::mpsc::channel;
use std::time::Duration;

use foliosync::{Document, Part, Ready, Want};

/// Two pages: the first is 200×100 with a red left half; the second is 100×100 and blank.
fn sample() -> Vec<u8> {
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>",
        "<</Type/Pages/Kids[3 0 R 4 0 R]/Count 2>>",
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 5 0 R>>",
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]>>",
        "<</Length 28>>stream\n1 0 0 rg 0 0 100 100 re f   \nendstream",
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj{object}endobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(b"xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer<</Size 6/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF").bytes());
    out
}

fn whole(page: usize, width: u32) -> Want {
    Want { page, width, part: None, paper: None }
}

#[test]
fn renders_what_is_wanted() {
    let (send, pages) = channel();
    let doc = Document::open(sample(), move |ready| {
        if let Ready::Image(image) = ready {
            send.send(image).unwrap();
        }
    })
    .unwrap();
    assert_eq!(doc.pages(), [(200., 100.), (100., 100.)]);
    doc.want(vec![whole(0, 400), whole(7, 100), whole(1, 50)]);
    let next = || pages.recv_timeout(Duration::from_secs(20)).unwrap();
    let first = next();
    assert_eq!((first.want, first.width, first.height), (whole(0, 400), 400, 200));
    let pixel = |x: usize, y: usize| &first.pixels[(y * 400 + x) * 4..][..4];
    assert_eq!(pixel(50, 100), [0, 0, 255, 255], "蓝绿红的顺序");
    assert_eq!(pixel(350, 100), [255; 4]);
    let second = next();
    assert_eq!((second.want.page, second.width), (1, 50));

    doc.want(vec![whole(1, 60_000)]);
    let big = next();
    assert!(big.want == whole(1, 60_000) && big.width <= 4000, "太大的只渲染到上限");

    // A part is drawn at the requested size: the red edge is exactly in the middle
    let part = Part { x: 9_900, y: 5_000, width: 200, height: 100 };
    doc.want(vec![Want { page: 0, width: 20_000, part: Some(part), paper: None }]);
    let near = next();
    assert_eq!((near.width, near.height), (200, 100));
    let pixel = |x: usize| &near.pixels[(50 * 200 + x) * 4..][..4];
    assert_eq!((pixel(98), pixel(101)), (&[0, 0, 255, 255][..], &[255; 4][..]));

    // On dark paper the blank half takes its color, and red stays red
    doc.want(vec![Want { paper: Some([30, 31, 32]), ..whole(0, 100) }]);
    let dark = next();
    let pixel = |x: usize| &dark.pixels[(25 * 100 + x) * 4..][..4];
    assert_eq!(pixel(80), [30, 31, 32, 255]);
    assert!(pixel(20)[2] > 200 && pixel(20)[0] < 150);
    drop(doc);
    assert!(pages.recv_timeout(Duration::from_secs(20)).is_err(), "关掉以后线程结束");
}

#[test]
fn damaged_files_are_errors() {
    for bytes in [&b""[..], b"%PDF-1.4", b"hello"] {
        assert!(Document::open(bytes.to_vec(), |_| ()).is_err());
    }
}
