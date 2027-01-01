//! 读 SyncTeX 数据，在源码的行和 PDF 的行之间对应。
//!
//! 不调用 TeX 自带的 `synctex` 命令：它每次都要重新读整个文件，选中时实时高亮会太慢。

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;

/// 1 PDF 点等于多少 TeX 的 sp。
const SP_PER_POINT: f64 = 65536. * 72.27 / 72.;
/// 盒子里还有别的行时，超过这个高度（点）就不是一行，而是并排的几栏。
const TALL: f32 = 40.;

/// PDF 上的一块，单位是点，原点在页面左上角。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// 第几页，从 0 开始。
    pub page: usize,
    /// 左。
    pub x: f32,
    /// 上。
    pub y: f32,
    /// 宽。
    pub w: f32,
    /// 高。
    pub h: f32,
}

/// PDF 上的一行，和它来自源码的哪些行。
#[derive(Debug)]
struct Line {
    spot: Spot,
    /// 文件编号和行号，已排序。
    sources: Vec<(u32, u32)>,
}

impl Line {
    /// LuaTeX 没有给所有的字记行号，没有记的写成输出这一页时读到的行，和这里的内容无关。
    fn forget(&mut self, shipped: Option<(u32, u32)>) {
        let Some((tag, number)) = shipped else { return };
        let other = |&(t, n): &(u32, u32)| (t, n) != (tag, number);
        // 前一行也在这里，就是一段正好跨到下一页，那是真的
        if self.sources.iter().any(other) && !self.sources.contains(&(tag, number.wrapping_sub(1))) {
            self.sources.retain(other);
        }
    }
}

/// 一份 PDF 的对应关系。
#[derive(Debug, Default)]
pub struct SyncTex {
    files: HashMap<u32, PathBuf>,
    /// 真实路径对应的编号，可能不止一个。
    tags: HashMap<PathBuf, Vec<u32>>,
    /// 按页排好。
    lines: Vec<Line>,
    /// 编号、行号、是 `lines` 的第几个，已排序。
    index: Vec<(u32, u32, u32)>,
}

/// 生成的文件里的一行是从哪里来的。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Origin {
    /// 来自这些行。
    pub lines: Vec<u32>,
    /// 原文里没有这一行时，离它最近的。
    pub near: Option<u32>,
}

/// 正在读的盒子。
struct Open {
    horizontal: bool,
    spot: Spot,
    /// 内容的来源；末尾的空白标的是段落结束的地方，所以分开放。
    sources: Vec<(u32, u32)>,
    trailing: Vec<(u32, u32)>,
    /// 在它里面已经找到的行从第几个开始。
    first_line: usize,
}

/// 真正的位置。Quarto 生成的 `.tex` 已经删掉了，就看它所在的文件夹。
fn real(path: &Path) -> PathBuf {
    let beside = || Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?));
    path.canonicalize().ok().or_else(beside).unwrap_or_else(|| path.to_owned())
}

impl SyncTex {
    /// 读 `pdf` 旁边的 SyncTeX 文件；没有就是 `None`。
    pub fn open(pdf: &Path) -> io::Result<Option<SyncTex>> {
        let dir = pdf.parent().unwrap_or(Path::new(""));
        for (extension, packed) in [("synctex.gz", true), ("synctex", false)] {
            let file = match std::fs::File::open(pdf.with_extension(extension)) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            return if packed {
                Self::read(BufReader::new(GzDecoder::new(file)), dir)
            } else {
                Self::read(BufReader::new(file), dir)
            }
            .map(Some);
        }
        Ok(None)
    }

    /// 读解压后的数据；相对路径从 `dir` 算起。
    pub fn read(mut data: impl BufRead, dir: &Path) -> io::Result<SyncTex> {
        let mut found = SyncTex::default();
        let mut open: Vec<Open> = vec![];
        let (mut page, mut last_y, mut page_start) = (0, 0., 0);
        // 经过 XDV 的（latexmk 编译的 XeLaTeX）从版心算起，要加上这个才是页面上的位置
        let mut offset = [0.; 2];
        // 输出这一页时 TeX 读到了哪里
        let mut shipped = None;
        let mut line = vec![];
        loop {
            line.clear();
            if data.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            let text = line.trim_ascii_end();
            let Some((&kind, rest)) = text.split_first() else { continue };
            match kind {
                b'I' if rest.starts_with(b"nput:") => {
                    let rest = String::from_utf8_lossy(&rest[5..]);
                    if let Some((tag, path)) = rest.split_once(':')
                        && let Ok(tag) = tag.parse()
                    {
                        found.files.insert(tag, crate::tidy(dir, path));
                    }
                }
                b'X' | b'Y' if rest.starts_with(b" Offset:") => {
                    offset[usize::from(kind == b'Y')] = points(&rest[8..]).unwrap_or(0.);
                }
                b'{' => {
                    page = number(rest).unwrap_or(1.).max(1.) as usize - 1;
                    open.clear();
                    page_start = found.lines.len();
                    shipped = None;
                }
                // 预先做好的图形片段，不是真的一页
                b'}' if rest == b"0" => found.lines.truncate(page_start),
                b'}' => {
                    let page = found.lines.get_mut(page_start..).unwrap_or_default();
                    page.iter_mut().for_each(|line| line.forget(shipped));
                }
                b'[' | b'(' => {
                    let Some(node) = Node::parse(rest, &mut last_y) else { continue };
                    let [w, h, d] = node.size;
                    let (x, y) = (node.x + offset[0], node.y + offset[1]);
                    let spot = Spot { page, x: x.min(x + w), y: y - h, w: w.abs(), h: h + d };
                    let first_line = found.lines.len();
                    let horizontal = kind == b'(';
                    shipped = shipped.or(Some((node.tag, node.line)));
                    open.push(Open { horizontal, spot, sources: vec![], trailing: vec![], first_line });
                }
                b']' | b')' => {
                    if let Some(closed) = open.pop() {
                        found.close(closed, open.last_mut());
                    }
                }
                b'x' | b'k' | b'g' | b'$' | b'v' | b'h' | b'r' => {
                    let Some(node) = Node::parse(rest, &mut last_y) else { continue };
                    if let Some(parent) = open.last_mut().filter(|o| o.horizontal && node.line > 0) {
                        if matches!(kind, b'k' | b'g') {
                            parent.trailing.push((node.tag, node.line));
                        } else {
                            parent.sources.append(&mut parent.trailing);
                            parent.sources.push((node.tag, node.line));
                        }
                    }
                }
                _ => {}
            }
        }
        found.finish();
        Ok(found)
    }

    /// 一个盒子读完了：外面不是水平盒子时，它就是一行。
    fn close(&mut self, mut closed: Open, parent: Option<&mut Open>) {
        if !closed.horizontal {
            return;
        }
        if closed.sources.is_empty() {
            closed.sources = std::mem::take(&mut closed.trailing);
        }
        if let Some(parent) = parent.filter(|p| p.horizontal) {
            if !closed.sources.is_empty() {
                parent.sources.append(&mut parent.trailing);
                parent.sources.append(&mut closed.sources);
            }
            return;
        }
        if closed.first_line < self.lines.len() {
            if closed.spot.h > TALL {
                return;
            }
            // 行内的分式、小表格也是一层层的盒子，算这一行的
            for inner in self.lines.drain(closed.first_line..) {
                closed.sources.extend(inner.sources);
            }
        }
        closed.sources.sort_unstable();
        closed.sources.dedup();
        if !closed.sources.is_empty() && closed.spot.w > 0. && closed.spot.h > 0. {
            self.lines.push(Line { spot: closed.spot, sources: closed.sources });
        }
    }

    fn finish(&mut self) {
        let files = &self.files;
        for line in &mut self.lines {
            line.sources.retain(|(tag, _)| files.contains_key(tag));
        }
        self.lines.retain(|line| !line.sources.is_empty());
        self.lines.sort_by_key(|line| line.spot.page);
        for (i, line) in self.lines.iter().enumerate() {
            self.index.extend(line.sources.iter().map(|&(tag, number)| (tag, number, i as u32)));
        }
        self.index.sort_unstable();
        self.fill_gaps();
        // 只有出现在 PDF 里的文件才需要查真实路径，宏包有几百个
        for (&tag, path) in &self.files {
            let at = self.index.partition_point(|&(t, ..)| t < tag);
            if self.index.get(at).is_some_and(|&(t, ..)| t == tag) {
                let real = real(path);
                self.tags.entry(real).or_default().push(tag);
            }
        }
    }

    /// 一段的中间几行可能没有记录，因为 TeX 只在换字体、公式这些地方记一笔。
    /// 前后两行都排在同一行里，中间的就也算这一行的。
    fn fill_gaps(&mut self) {
        let index = &self.index;
        let recorded = |tag, line| {
            let at = index.partition_point(|&(t, l, _)| (t, l) < (tag, line));
            index.get(at).is_some_and(|&(t, l, _)| (t, l) == (tag, line))
        };
        let mut added = vec![];
        for (i, line) in self.lines.iter_mut().enumerate() {
            let gaps = line.sources.windows(2).filter(|w| w[0].0 == w[1].0);
            let missing: Vec<_> = gaps
                .flat_map(|w| {
                    let tag = w[0].0;
                    (w[0].1 + 1..w[1].1).take_while(move |&l| !recorded(tag, l)).map(move |l| (tag, l))
                })
                .collect();
            added.extend(missing.iter().map(|&(tag, l)| (tag, l, i as u32)));
            line.sources.extend(missing);
            line.sources.sort_unstable();
        }
        self.index.extend(added);
        self.index.sort_unstable();
    }

    /// `from` 是从 `to` 生成的：把它的行号换成 `to` 的，其他文件的去掉。`origin` 说每一行是怎么来的。
    pub fn redirect(mut self, from: &Path, to: &Path, origin: impl Fn(u32) -> Origin) -> SyncTex {
        let tags = self.tags(from).to_vec();
        for line in &mut self.lines {
            let origins = line.sources.iter().filter(|(tag, _)| tags.contains(tag)).map(|&(_, line)| origin(line));
            let origins: Vec<_> = origins.collect();
            line.sources = origins.iter().flat_map(|origin| origin.lines.iter().map(|&to| (0, to))).collect();
            if line.sources.is_empty() {
                line.sources = origins.iter().find_map(|origin| origin.near).map(|to| (0, to)).into_iter().collect();
            }
            line.sources.sort_unstable();
            line.sources.dedup();
        }
        let mut changed = SyncTex { lines: self.lines, ..SyncTex::default() };
        changed.files.insert(0, to.to_owned());
        changed.finish();
        changed
    }

    /// 有没有用到这个文件。
    pub fn contains(&self, file: &Path) -> bool {
        !self.tags(file).is_empty()
    }

    fn tags(&self, file: &Path) -> &[u32] {
        let real = real(file);
        self.tags.get(&real).map_or(&[], Vec::as_slice)
    }

    /// 源码的这些行排在 PDF 的哪些行。行号从 1 开始。
    pub fn lines(&self, file: &Path, lines: RangeInclusive<usize>) -> Vec<Spot> {
        let mut found = vec![];
        for &tag in self.tags(file) {
            let from = self.index.partition_point(|&(t, l, _)| (t, l as usize) < (tag, *lines.start()));
            let hits = self.index[from..].iter().take_while(|&&(t, l, _)| t == tag && l as usize <= *lines.end());
            found.extend(hits.map(|&(.., i)| i));
        }
        found.sort_unstable();
        found.dedup();
        found.into_iter().map(|i| self.lines[i as usize].spot).collect()
    }

    /// 离源码这一行最近的位置；这一行自己不排版时（空行、注释）取后面最近的，再没有就取前面的。
    pub fn nearest(&self, file: &Path, line: usize) -> Option<Spot> {
        let near = self.tags(file).iter().filter_map(|&tag| {
            let at = self.index.partition_point(|&(t, l, _)| (t, l as usize) < (tag, line));
            let after = self.index.get(at).filter(|&&(t, ..)| t == tag);
            let before = at.checked_sub(1).and_then(|at| self.index.get(at)).filter(|&&(t, ..)| t == tag);
            let &(_, found, _) = after.or(before)?;
            // 同一行可能排成几行，要第一行
            let first = self.index.partition_point(|&(t, l, _)| (t, l) < (tag, found));
            Some(self.index[first])
        });
        let best = near.min_by_key(|&(_, l, i)| ((l as usize).abs_diff(line), i))?;
        Some(self.lines[best.2 as usize].spot)
    }

    fn on_page(&self, page: usize) -> &[Line] {
        let from = self.lines.partition_point(|l| l.spot.page < page);
        let to = self.lines.partition_point(|l| l.spot.page <= page);
        &self.lines[from..to]
    }

    /// 页面上这一点来自哪个文件的第几行。
    pub fn at(&self, page: usize, x: f32, y: f32) -> Option<(&Path, usize)> {
        let gap = |from: f32, size: f32, at: f32| (from - at).max(at - from - size).max(0.);
        let distance = |s: &Spot| gap(s.y, s.h, y) * 4. + gap(s.x, s.w, x);
        let line = self.on_page(page).iter().min_by(|a, b| distance(&a.spot).total_cmp(&distance(&b.spot)))?;
        let &(tag, number) = line.sources.first()?;
        Some((&self.files[&tag], number as usize))
    }

    /// 页面上和这个框相交的行：在 PDF 上的位置，和各文件里的行号。
    pub fn within(&self, area: Spot) -> (Vec<Spot>, Vec<(&Path, Vec<usize>)>) {
        let meets =
            |s: &Spot| s.x < area.x + area.w && area.x < s.x + s.w && s.y < area.y + area.h && area.y < s.y + s.h;
        let hits: Vec<_> = self.on_page(area.page).iter().filter(|l| meets(&l.spot)).collect();
        let mut sources: Vec<_> = hits.iter().flat_map(|l| l.sources.iter().copied()).collect();
        sources.sort_unstable();
        sources.dedup();
        let files = sources
            .chunk_by(|a, b| a.0 == b.0)
            .map(|c| (self.files[&c[0].0].as_path(), c.iter().map(|&(_, l)| l as usize).collect()))
            .collect();
        (hits.iter().map(|l| l.spot).collect(), files)
    }
}

/// 一条记录：`编号,行[,列]:x,y[:宽[,高,深]]`。
struct Node {
    tag: u32,
    line: u32,
    x: f32,
    y: f32,
    size: [f32; 3],
}

impl Node {
    /// `y` 写成 `=` 时和上一条相同。
    fn parse(text: &[u8], last_y: &mut f32) -> Option<Node> {
        let mut parts = text.split(|&b| b == b':');
        let mut link = parts.next()?.split(|&b| b == b',').map(number);
        let mut place = parts.next()?.split(|&b| b == b',');
        let x = points(place.next()?)?;
        let y = match place.next()? {
            b"=" => *last_y,
            y => points(y)?,
        };
        *last_y = y;
        let mut size = [0.; 3];
        for (to, from) in size.iter_mut().zip(parts.next().unwrap_or_default().split(|&b| b == b',')) {
            *to = points(from).unwrap_or(0.);
        }
        Some(Node { tag: link.next()?? as u32, line: link.next()?? as u32, x, y, size })
    }
}

fn number(text: &[u8]) -> Option<f64> {
    std::str::from_utf8(text).ok()?.parse::<i64>().ok().map(|n| n as f64)
}

fn points(text: &[u8]) -> Option<f32> {
    Some((number(text)? / SP_PER_POINT) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两栏，左栏两行，右栏一行；左栏第一行里有个分式。
    const DATA: &str = "SyncTeX Version:1
Input:1:/没有/./main.tex
Input:2:one.tex
Output:pdf
Content:
{2
(1,17:0,52099153:6578176,6578176,0
g1,17:6578176,52099153
)
}0
{2
[1,99:0,47361280:39468000,39468000,0
(1,99:0,47361280:39468000,39468000,0
[1,20:0,6578100:13156200,6578100,0
(1,12:0,1315620:13156200,657810,0
x1,10:0,1315620
[1,10:657810,1315620:657810,657810,0
(1,10:657810,1315620:657810,328905,0
x1,10:657810,1315620
)
]
g1,11:1315620,=
x1,11:1973430,=
g1,12:2631240,=
)
(1,12:0,2631240:13156200,657810,0
x1,11:0,2631240
k9,0:0,2631240:5
g1,12:0,2631240
)
]
g1,99:13156200,6578100
[1,99:19734300,6578100:13156200,6578100,0
(2,3:19734300,1315620:13156200,657810,0
x2,3:19734300,1315620
x2,6:19734300,1315620
)
]
)
]
}2
";

    #[test]
    fn offsets_move_everything() {
        let read = |data: &str| SyncTex::read(data.as_bytes(), Path::new("")).unwrap();
        let moved = DATA.replace("Content:", "X Offset:4736287\nY Offset:4736287\nContent:");
        let (plain, moved) = (read(DATA), read(&moved));
        assert!(!plain.lines.is_empty());
        for (a, b) in plain.lines.iter().zip(&moved.lines) {
            assert!(
                (b.spot.x - a.spot.x - 72.).abs() < 0.01 && (b.spot.y - a.spot.y - 72.).abs() < 0.01,
                "{a:?} {b:?}"
            );
        }
    }

    #[test]
    fn maps_both_ways() {
        let s = SyncTex::read(DATA.as_bytes(), Path::new("/没有")).unwrap();
        let (main, one) = (Path::new("/没有/main.tex"), Path::new("/没有/one.tex"));
        assert!(s.contains(main) && s.contains(one) && !s.contains(Path::new("/别的.tex")));
        let first = Spot { page: 1, x: 0., y: 10., w: 200., h: 10. };
        let near = |a: Spot, b: Spot| {
            a.page == b.page
                && [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)].iter().all(|(a, b)| (a - b).abs() < 0.1)
        };
        let found = s.lines(main, 10..=10);
        assert!(found.len() == 1 && near(found[0], first), "{found:?}");
        assert_eq!(s.lines(main, 10..=11).len(), 2);
        assert!(s.lines(main, 12..=30).is_empty(), "行尾的空白不算");
        assert!(near(s.nearest(main, 1).unwrap(), first) && s.nearest(main, 50).is_some());
        assert_eq!(s.nearest(Path::new("/别的.tex"), 1), None);

        assert_eq!(s.at(1, 20., 15.), Some((main, 10)));
        assert_eq!(s.at(1, 20., 38.), Some((main, 11)));
        assert_eq!(s.at(1, 350., 15.), Some((one, 3)), "右栏");
        assert_eq!(s.at(0, 1., 1.), None, "图形片段不是一页");
        assert_eq!(s.lines(one, 4..=4).len(), 1, "没有记录的行，跟前后两行在一起");
        assert_eq!(s.within(Spot { page: 1, x: 350., y: 12., w: 1., h: 1. }).1, [(one, vec![3, 4, 5, 6])]);
        let (spots, files) = s.within(Spot { page: 1, x: 5., y: 5., w: 10., h: 60. });
        assert_eq!((spots.len(), files), (2, vec![(main, vec![10, 11])]));
    }

    #[test]
    fn forgets_where_the_page_was_shipped() {
        let page = |first: u32, second: u32| {
            format!(
                "Input:1:/d/a.tex\n{{1\n[1,30:0,47361280:39468000,39468000,0\n(1,{first}:0,1315620:13156200,657810,0\n\
                 g1,{first}:0,1315620\nx1,{first}:0,1315620\nx1,{second}:9,1315620\n)\n]\n}}1\n"
            )
        };
        let sources = |text: String| {
            let s = SyncTex::read(text.as_bytes(), Path::new("")).unwrap();
            (1..40).filter(|&line| !s.lines(Path::new("/d/a.tex"), line..=line).is_empty()).collect::<Vec<_>>()
        };
        assert_eq!(sources(page(10, 30)), [10]);
        assert_eq!(sources(page(29, 30)), [29, 30]);
        assert_eq!(sources(page(30, 30)), [30]);
    }

    #[test]
    fn redirects_to_the_original() {
        let s = SyncTex::read(DATA.as_bytes(), Path::new("/没有")).unwrap();
        let origin = |line| match line {
            10 => Origin { lines: vec![3, 4], near: Some(4) },
            _ => Origin { lines: vec![], near: Some(7) },
        };
        let (main, qmd) = (Path::new("/没有/main.tex"), Path::new("/没有/a.qmd"));
        let s = s.redirect(main, qmd, origin);
        assert!(!s.contains(main) && s.contains(qmd));
        assert_eq!(s.at(1, 20., 15.), Some((qmd, 3)));
        assert_eq!(s.at(1, 20., 38.), Some((qmd, 7)));
        assert_eq!(s.lines(qmd, 4..=4).len(), 1);
    }

    #[test]
    fn damaged_data_does_not_panic() {
        for cut in (0..DATA.len()).filter(|&i| DATA.is_char_boundary(i)) {
            SyncTex::read(&DATA.as_bytes()[..cut], Path::new("")).unwrap();
        }
        SyncTex::read(&b"{0\n(1:2\n)\n]\n(-1,-5:=,=\n(1,2:3,4:-5,-6,7\nx1,1:1,1\n)\n\xff\n"[..], Path::new(""))
            .unwrap();
    }
}
