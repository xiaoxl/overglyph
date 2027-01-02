//! `foliosync` for web pages: everything about one PDF, without threads.
//!
//! An instance keeps its PDF until the whole WebAssembly instance goes away, so each new version of a PDF gets a new
//! one. The page does that by using a new worker, which also means that a damaged PDF can't take anything else down.
//!
//! Boxes go to JavaScript as five numbers in a row: page, left, top, width and height, in points. Files are numbers too:
//! their place in [`Preview::read_sync`]'s answer, because only the other side can tell which of them are the same.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use foliosync::quarto::Map;
use foliosync::synctex::{Spot, SyncTex};
use foliosync::text::{Entry, PageText, Target};
use foliosync::{Drag, Order, Painter, Paper, Part, Pdf, Want};
use wasm_bindgen::prelude::*;

/// An open PDF and its source mapping.
#[wasm_bindgen]
pub struct Preview {
    painter: Painter<'static>,
    sync: SyncTex,
    files: Vec<PathBuf>,
    texts: HashMap<usize, PageText>,
    drag: Option<Drag>,
    paper: Option<Paper>,
}

/// A drawn page or part of one.
#[wasm_bindgen(getter_with_clone)]
pub struct Picture {
    /// The width in pixels.
    pub width: u32,
    /// The height in pixels.
    pub height: u32,
    /// Red, green, blue and alpha for each pixel.
    pub pixels: Vec<u8>,
}

/// What is selected.
#[wasm_bindgen(getter_with_clone)]
pub struct Selection {
    /// The boxes of the typeset lines.
    pub marks: Vec<f32>,
    /// The boxes of the selected text.
    pub areas: Vec<f32>,
    /// The selected text.
    pub text: String,
    /// For each source line, the number of its file.
    pub files: Vec<u32>,
    /// The source lines, counting from 1.
    pub lines: Vec<u32>,
}

/// What was found on a page.
#[wasm_bindgen(getter_with_clone)]
pub struct Matches {
    /// The boxes of all of them, one match after the other.
    pub areas: Vec<f32>,
    /// How many boxes each match has: more than one if it goes over the end of a line.
    pub counts: Vec<u32>,
}

/// The outline that is in the PDF, as one list for each field.
#[wasm_bindgen(getter_with_clone)]
pub struct Outline {
    /// The titles.
    pub titles: Vec<String>,
    /// Their levels, from 0.
    pub levels: Vec<u8>,
    /// The pages, from 0; a number that no page has if a title doesn't point anywhere in this PDF.
    pub pages: Vec<u32>,
    /// The distances from the top of the page, in points.
    pub tops: Vec<f32>,
}

/// A place in the source.
#[wasm_bindgen]
pub struct Source {
    /// The number of the file.
    pub file: u32,
    /// The line, counting from 1.
    pub line: u32,
}

/// Where a link points: an address, or a page of this PDF and the distance from its top.
#[wasm_bindgen(getter_with_clone)]
pub struct Link {
    /// The web address.
    pub url: Option<String>,
    /// The page, from 0.
    pub page: u32,
    /// The distance from the top of the page, in points.
    pub y: f32,
}

#[wasm_bindgen]
impl Preview {
    /// Opens a PDF.
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: Vec<u8>) -> Result<Preview, String> {
        let pdf = Pdf::new(bytes).map_err(|e| format!("{e:?}"))?;
        // Given back with the whole instance, see above
        let painter = Painter::new(Box::leak(Box::new(pdf)));
        Ok(Preview { painter, sync: SyncTex::default(), files: vec![], texts: HashMap::new(), drag: None, paper: None })
    }

    /// The width and height of each page, in points, one after the other.
    pub fn pages(&self) -> Vec<f32> {
        self.painter.pages().into_iter().flat_map(|(w, h)| [w, h]).collect()
    }

    /// Draws a page so that it is `width` pixels wide.
    pub fn paint(&mut self, page: usize, width: u32) -> Option<Picture> {
        self.draw(Want { page, width, part: None, paper: self.paper })
    }

    /// Draws part of a page that would be `whole` pixels wide.
    pub fn paint_part(&mut self, page: usize, whole: u32, x: u32, y: u32, width: u32, height: u32) -> Option<Picture> {
        self.draw(Want { page, width: whole, part: Some(Part { x, y, width, height }), paper: self.paper })
    }

    /// From now on, pages are dark with this color (red, green, blue) as the paper, or with no color as they are.
    pub fn set_paper(&mut self, color: &[u8]) {
        self.paper = match *color {
            [red, green, blue] => Some([blue, green, red]),
            _ => None,
        };
    }

    /// Finds text on a page.
    pub fn find(&mut self, page: usize, query: &str) -> Matches {
        let text = self.text(page);
        let found: Vec<_> = text.find(query).into_iter().map(|range| text.areas(range)).collect();
        let counts = found.iter().map(|areas| areas.len() as u32).collect();
        Matches { areas: found.iter().flatten().flat_map(|a| [page as f32, a.x, a.y, a.w, a.h]).collect(), counts }
    }

    /// The outline that is in the PDF.
    pub fn outline(&mut self) -> Outline {
        let all = self.painter.outline();
        let place = |entry: &Entry| match entry.target {
            Some(Target::Page(page, y)) => Some((page as u32, y)),
            _ => None,
        };
        Outline {
            levels: all.iter().map(|entry| entry.level).collect(),
            pages: all.iter().map(|entry| place(entry).map_or(u32::MAX, |(page, _)| page)).collect(),
            tops: all.iter().map(|entry| place(entry).map_or(0., |(_, y)| y)).collect(),
            titles: all.into_iter().map(|entry| entry.title).collect(),
        }
    }

    fn draw(&mut self, want: Want) -> Option<Picture> {
        let bitmap = self.painter.paint(want, Order::Rgba)?;
        Some(Picture { width: bitmap.width, height: bitmap.height, pixels: bitmap.pixels })
    }

    /// Reads the SyncTeX file that belongs to the PDF, and returns the names of the files as they are written in it.
    pub fn read_sync(&mut self, data: &[u8]) -> Result<Vec<String>, String> {
        self.sync = SyncTex::from_bytes(data, Path::new("")).map_err(|e| e.to_string())?;
        self.files = self.sync.files().map(Path::to_owned).collect();
        Ok(self.names())
    }

    /// The PDF was typeset from a generated file, number `tex`: uses the files it was made from instead, whose names are
    /// returned. `exact` and `near` are those of [`Map`], one after the other.
    pub fn redirect(&mut self, tex: usize, files: Vec<String>, exact: &[u32], near: &[u32]) -> Vec<String> {
        if let Some(tex) = self.files.get(tex).cloned() {
            let places = |flat: &[u32]| flat.as_chunks::<3>().0.to_vec();
            let files = files.into_iter().map(PathBuf::from).collect();
            let map = Map { files, exact: places(exact), near: places(near) };
            self.sync = map.apply(std::mem::take(&mut self.sync), &tex);
            self.files = self.sync.files().map(Path::to_owned).collect();
        }
        self.names()
    }

    fn names(&self) -> Vec<String> {
        self.files.iter().map(|file| file.to_string_lossy().into_owned()).collect()
    }

    /// Where these lines of a file are; it may go by several numbers.
    pub fn lines(&self, files: &[u32], from: usize, to: usize) -> Vec<f32> {
        flat(self.paths(files).flat_map(|file| self.sync.lines(file, from..=to)))
    }

    /// Where the text being written is; see [`SyncTex::writing`].
    pub fn writing(&self, files: &[u32], line: usize, part: f32) -> Vec<f32> {
        flat(self.paths(files).find_map(|file| self.sync.writing(file, line, part)))
    }

    /// The place nearest to this line.
    pub fn nearest(&self, files: &[u32], line: usize) -> Vec<f32> {
        flat(self.paths(files).find_map(|file| self.sync.nearest(file, line)))
    }

    /// The source of what is at this point.
    pub fn at(&self, page: usize, x: f32, y: f32) -> Option<Source> {
        let (file, line) = self.sync.at(page, x, y)?;
        Some(Source { file: self.number(file)?, line: line as u32 })
    }

    /// The link at this point.
    pub fn link(&mut self, page: usize, x: f32, y: f32) -> Option<Link> {
        let text = self.text(page);
        let (_, target) = text.links.iter().find(|(area, _)| area.contains(x, y))?;
        Some(match target {
            Target::Url(url) => Link { url: Some(url.clone()), page: 0, y: 0. },
            Target::Page(page, y) => Link { url: None, page: *page as u32, y: *y },
        })
    }

    /// The mouse was pressed here.
    pub fn press(&mut self, page: usize, x: f32, y: f32) {
        self.drag = Some(Drag::new(page, (x, y)));
    }

    /// The mouse is now here, still pressed. Returns what is selected, if anything.
    pub fn drag(&mut self, page: usize, x: f32, y: f32) -> Option<Selection> {
        let drag = self.drag.as_mut()?;
        drag.move_to(page, (x, y));
        let drag = *drag;
        if !drag.selects() {
            return None;
        }
        let text = self.text(drag.page);
        let range = text.between(drag.from, drag.to);
        let page = drag.page as f32;
        let areas = text.areas(range.clone()).into_iter().flat_map(|a| [page, a.x, a.y, a.w, a.h]).collect();
        let text = text.text()[range].to_owned();
        let (marks, sources) = self.sync.within(drag.area());
        let sources = sources.into_iter().filter_map(|(file, lines)| Some((self.number(file)?, lines)));
        let sources = sources.flat_map(|(file, lines)| lines.into_iter().map(move |line| (file, line as u32)));
        let (files, lines) = sources.unzip();
        Some(Selection { marks: flat(marks), areas, text, files, lines })
    }

    fn text(&mut self, page: usize) -> &PageText {
        self.texts.entry(page).or_insert_with(|| self.painter.text(page))
    }

    fn paths(&self, files: &[u32]) -> impl Iterator<Item = &Path> {
        files.iter().filter_map(|file| self.files.get(*file as usize)).map(PathBuf::as_path)
    }

    fn number(&self, file: &Path) -> Option<u32> {
        self.files.iter().position(|known| known == file).map(|at| at as u32)
    }
}

fn flat(spots: impl IntoIterator<Item = Spot>) -> Vec<f32> {
    spots.into_iter().flat_map(|spot| [spot.page as f32, spot.x, spot.y, spot.w, spot.h]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PDF: &[u8] = b"%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R>>endobj
4 0 obj<</Length 27>>stream
1 0 0 rg 0 0 100 100 re f
endstream endobj
trailer<</Root 1 0 R>>
";

    const SYNC: &str = "SyncTeX Version:1
Input:1:./main.tex
Input:2:C:/work/one.tex
Output:pdf
Content:
{1
[1,9:0,6578176:13156352,6578176,0
(2,3:657817,1315635:6578176,657817,0
g2,3:1315635,1315635
)
(1,5:657817,3289088:6578176,657817,0
g1,5:1315635,3289088
)
]
}1
";

    #[test]
    fn draws_and_maps() {
        assert!(Preview::new(b"no".to_vec()).is_err());
        let mut preview = Preview::new(PDF.to_vec()).unwrap();
        assert_eq!(preview.pages(), [200., 100.]);
        let picture = preview.paint(0, 400).unwrap();
        assert_eq!((picture.width, picture.height), (400, 200));
        let pixel = |x: usize| &picture.pixels[(50 * 400 + x) * 4..][..4];
        assert_eq!((pixel(100), pixel(300)), (&[255, 0, 0, 255][..], &[255; 4][..]));
        assert!(preview.paint(7, 400).is_none());
        let part = preview.paint_part(0, 400, 150, 0, 100, 50).unwrap();
        assert_eq!((part.width, part.pixels[0], part.pixels[99 * 4 + 1]), (100, 255, 255));

        preview.set_paper(&[30, 31, 32]);
        assert_eq!(preview.paint(0, 400).unwrap().pixels[300 * 4..][..4], [30, 31, 32, 255]);
        preview.set_paper(&[]);
        assert_eq!(preview.paint(0, 400).unwrap().pixels[300 * 4..][..4], [255; 4]);
        assert_eq!(preview.find(0, "x").counts, []);
        assert!(preview.outline().titles.is_empty());

        let files = preview.read_sync(SYNC.as_bytes()).unwrap();
        let number = |name: &str| files.iter().position(|file| Path::new(file) == Path::new(name)).unwrap() as u32;
        let (main, one) = (number("main.tex"), number("C:/work/one.tex"));
        let [page, x, y, ..] = preview.lines(&[one], 1, 4)[..] else { panic!() };
        assert_eq!(page, 0.);
        let source = preview.at(0, x + 1., y + 1.).unwrap();
        assert_eq!((source.file, source.line), (one, 3));
        assert_eq!(preview.lines(&[main], 1, 4), []);
        assert_eq!(preview.nearest(&[main], 1).len(), 5);
        assert_eq!(preview.writing(&[main], 5, 0.5), preview.nearest(&[main], 5));

        assert!(preview.drag(0, 1., 1.).is_none(), "not pressed");
        preview.press(0, x + 1., y + 1.);
        assert!(preview.drag(0, x + 2., y + 1.).is_none(), "hardly moved");
        let selected = preview.drag(0, x + 30., y + 2.).unwrap();
        assert_eq!((selected.files, selected.lines), (vec![one], vec![3]));
        assert_eq!(selected.marks.len(), 5);
        assert!(preview.link(0, 1., 1.).is_none());

        let made = preview.redirect(one as usize, vec!["/d/a.qmd".into()], &[3, 0, 12], &[3, 0, 12]);
        assert!(made.iter().map(Path::new).eq([Path::new("/d/a.qmd")]));
        let source = preview.at(0, x + 1., y + 1.).unwrap();
        assert_eq!((source.file, source.line), (0, 12));
    }
}
