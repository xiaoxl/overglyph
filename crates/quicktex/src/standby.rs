//! 读好宏包、停在正文里等着的引擎。
//!
//! 每次编译都要重新读一遍所有宏包，短的文档大半时间花在这里。所以让引擎提前读完导言区，做完 `\begin{document}`
//! 要做的事（读上一遍的 `.aux`，有的宏包这时才加载字体），停下来等着；要编译时才让它读后面的。
//!
//! 可以停在正文开头，也可以先排完前面的，停在正在写的地方前面（`stops`）。
//!
//! 它把所有东西写在自己的文件夹里，不碰上一次的结果。排完以后，新旧 `.aux` 一样，这一遍就是最终结果。拿不准的时候
//! 一律当作不能用，回到正常编译。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use host::process::{self, Cancel, Failure, Held};

use crate::numbers::{Changes, Guess, State};
use crate::scan::Scan;
use crate::stops::{Deep, head};
use crate::{Job, OUT, Output, log};

/// 等着的引擎用的文件夹，在输出文件夹里面。每个引擎在里面还有自己的一个。
const FOLDER: &str = "standby";

/// 导言区的副本；日志里会出现它的名字，行号和主文件的一样。不叫 `.tex`，在项目里查找时才不会找到它。引擎打开着它，所以不能直接用原来的文件：Windows 上会存不了盘。
const COPY: &str = "overglyph-standby.aux";

/// 唤醒之前写好的、变了的编号。
const NUMBERS: &str = "overglyph-numbers.aux";

/// 停在中间时，后面的文字放在自己文件夹里的这里。
const TAILS: &str = "overglyph-tail";

/// 引擎说出这个，就是准备好了。
const MARK: &str = "OVERGLYPH-STANDBY-READY";

/// 等得再久就不用了：`\today` 可能已经不对。
const OLD: Duration = Duration::from_secs(3600);

/// 等一行输入，再读变了的编号。
const WAIT: &str = r"\scrollmode\immediate\write16{@MARK@}\read-1 to\OGa\nonstopmode
\csname @@input\expandafter\endcsname\detokenize{@NUMBERS@} %
";

/// 读后面的文字。
const NEXT: &str = r"\csname @@input\expandafter\endcsname\detokenize{@TAIL@} %
";

/// 停在开头时接在 [`WAIT`] 后面：读原来的文件，跳过 `\begin{document}` 和以前的部分。
/// 直接读原来的文件，报错的行号和 SyncTeX 才是对的。`\begin` 可能是导言区里别的环境，所以要一个个看。
const SKIP: &str = r"\long\def\OGs#1\begin#2{\def\OGa{#2}\ifx\OGa\OGb\expandafter\OGd\else\expandafter\OGs\fi}%
\def\OGb{document}\def\OGd{\ignorespaces}%
\expandafter\expandafter\expandafter\OGs\csname @@input\expandafter\endcsname\detokenize{@MAIN@} %
";

/// 编译开始时的源码。以后再读，可能已经改了，或者正写到一半。
pub(crate) struct Seen {
    /// 主文件。
    pub text: Vec<u8>,
    pub scan: Option<Arc<Scan>>,
}

/// 等着正文的引擎。
pub(crate) struct Standby {
    held: Held,
    job: Job,
    /// 自己的文件夹，用完就删掉。
    own: Folder,
    /// 它读的导言区。
    preamble: Vec<u8>,
    /// 启动的时间，用来看读过的文件后来有没有改。
    started: SystemTime,
    since: Instant,
    /// 放进它的文件夹里的 `.aux` 这类文件，有的它已经读过了。
    given: HashMap<PathBuf, Vec<u8>>,
    /// 它读到的编号。
    state: State,
    /// 停下来以前已经读过或者打开来写的，换掉也没有用了。
    used: HashSet<PathBuf>,
    /// 参考文献这类由别的程序处理的文件，变了就要用 `latexmk`。
    others: Vec<Source>,
    deep: Option<Deep>,
}

/// 现在的情况。
pub(crate) struct Now {
    /// 输出文件夹里下一遍要读的文件。
    pub files: HashMap<PathBuf, Vec<u8>>,
    /// 这一遍排出来应该是什么样子。
    pub guess: Guess,
}

/// 要告诉引擎什么。
pub(crate) struct Plan {
    /// 它照着排的编号，排出来的也是这样就对了。
    expected: State,
    changes: Changes,
    /// 换成新的文件。
    files: HashMap<PathBuf, Vec<u8>>,
}

/// 排好的一遍。
pub(crate) struct Made {
    pub output: Output,
    /// 不是最后的时候，让引擎再排一遍就行，不需要别的程序。
    pub again: bool,
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 别的程序读过的文件，和它读的时候的样子。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Source {
    name: String,
    /// 1970 年以来的秒数。
    time: f64,
    size: u64,
}

impl Source {
    fn same(&self, dir: &Path) -> bool {
        let found = fs::metadata(dir.join(&self.name)).ok();
        let time = found.as_ref().and_then(|found| found.modified().ok()?.duration_since(UNIX_EPOCH).ok());
        // 有的 Perl 只记到秒
        found.is_some_and(|found| found.len() == self.size)
            && time.is_some_and(|time| {
                let time = time.as_secs_f64();
                (time - self.time).abs() < 0.01 || self.time == time.floor()
            })
    }
}

/// `\begin{document}` 以前的部分；它不在这个文件里就是 `None`。
fn preamble(text: &[u8]) -> Option<&[u8]> {
    const BEGIN: &[u8] = b"\\begin{document}";
    let mut start = 0;
    for line in text.split_inclusive(|b| *b == b'\n') {
        let comment = (0..line.len()).find(|&i| line[i] == b'%' && (i == 0 || line[i - 1] != b'\\'));
        let code = &line[..comment.unwrap_or(line.len())];
        if let Some(at) = code.windows(BEGIN.len()).position(|w| w == BEGIN) {
            return Some(&text[..start + at]);
        }
        start += line.len();
    }
    None
}

/// 编译的结果，或者只跟某一次运行有关。其余的是下一遍要读的。
fn is_product(name: &str) -> bool {
    name == COPY
        || name == NUMBERS
        || [".pdf", ".log", ".synctex.gz", ".synctex", ".synctex(busy)", ".fls", ".fdb_latexmk", ".blg", ".xdv"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// `dir` 里下一遍要读的文件，路径是相对的。
pub(crate) fn carried(dir: &Path) -> io::Result<HashMap<PathBuf, Vec<u8>>> {
    let (mut found, mut next) = (HashMap::new(), vec![PathBuf::new()]);
    while let Some(folder) = next.pop() {
        for entry in fs::read_dir(dir.join(&folder))? {
            let entry = entry?;
            let path = folder.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                if path != Path::new(FOLDER) && path != Path::new(TAILS) {
                    next.push(path);
                }
            } else if !is_product(&entry.file_name().to_string_lossy()) {
                found.insert(path, fs::read(entry.path())?);
            }
        }
    }
    Ok(found)
}

fn put(dir: &Path, name: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(path, bytes)
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// 正常编译以后，`latexmk` 记下来的、不是引擎自己读的文件，例如 `.bib`。没有记录就是 `None`。
fn recorded(record: &str, engine: &str, out: &str) -> Option<Vec<Source>> {
    let quoted = |line: &str| Some(line.split_once('"')?.1.split_once('"')?.0.to_owned());
    let (mut found, mut outside, mut any) = (vec![], false, false);
    for line in record.lines() {
        if line.starts_with('[') {
            any = true;
            // latexmk 把 pdfLaTeX 那一步叫作 pdflatex，XeLaTeX 的叫 xelatex
            outside = quoted(line)? != engine;
        } else if outside && line.starts_with("  \"") {
            let name = quoted(line)?;
            let inside = name.trim_start_matches("./").starts_with(&format!("{out}/"));
            if !inside && !line.trim_end().ends_with(')') {
                let mut rest = line.trim_start()[name.len() + 2..].split_whitespace();
                found.push(Source { time: rest.next()?.parse().ok()?, size: rest.next()?.parse().ok()?, name });
            }
        }
    }
    any.then_some(found)
}

/// 刚用 `latexmk` 编译完，它读了哪些不归引擎管的文件。
pub(crate) fn others(job: &Job) -> Option<Vec<Source>> {
    let out = job.main.with_file_name(OUT);
    // 程序突然结束时没有收拾好的；新的可能是别的窗口正在用的
    for entry in fs::read_dir(out.join(FOLDER)).into_iter().flatten().flatten() {
        let time = entry.metadata().and_then(|data| data.modified()).ok();
        if time.and_then(|time| time.elapsed().ok()).is_some_and(|age| age > OLD) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let record = fs::read(out.join(job.main.with_extension("fdb_latexmk").file_name()?)).ok()?;
    recorded(&String::from_utf8_lossy(&record), job.engine?.program(), OUT)
}

fn next(folder: &str, name: &Path) -> String {
    NEXT.replace("@TAIL@", &format!("\"{folder}/{TAILS}/{}\"", slashes(name)))
}

/// 记录里提到的 `folder` 里的文件。
fn used(record: &str, folder: &str) -> HashSet<PathBuf> {
    let names = record.lines().filter_map(|line| line.strip_prefix("INPUT ").or_else(|| line.strip_prefix("OUTPUT ")));
    let inside = names.filter_map(|name| {
        let name = name.replace('\\', "/");
        name.split_once(&format!("{folder}/")).map(|(_, rest)| PathBuf::from(rest))
    });
    inside.collect()
}

fn slashes(name: &Path) -> String {
    name.to_string_lossy().replace('\\', "/")
}

impl Standby {
    /// 启动引擎，停下来以后返回。要在编译成功以后调用。`deep` 是停在哪里，没有就停在正文开头。
    /// 不适合这样做的文档返回 `None`。
    pub fn prepare(
        job: &Job,
        seen: &Seen,
        deep: Option<Deep>,
        given: HashMap<PathBuf, Vec<u8>>,
        others: Vec<Source>,
        cancel: &Cancel,
    ) -> Result<Option<Self>, Failure> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let (Some(dir), Some(name)) = (job.main.parent(), job.main.file_name().and_then(|n| n.to_str())) else {
            return Ok(None);
        };
        let (Some(stem), Some(engine)) = (name.strip_suffix(".tex"), job.engine) else { return Ok(None) };
        let Some(preamble) = preamble(&seen.text) else { return Ok(None) };
        // 引号和 % 放不进文件名的写法里；subfiles 的导言区在别的主文件里
        let odd = |name: &str| name.contains(['"', '%', '{', '}', '#', '~']) || name.contains("..");
        if odd(name) || preamble.windows(10).any(|w| w == b"{subfiles}") {
            return Ok(None);
        }
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = format!("{OUT}/{FOLDER}/{}-{number}", std::process::id());
        let own = Folder(dir.join(&folder));
        fs::create_dir_all(&own.0).map_err(Failure::Io)?;
        for (name, bytes) in &given {
            put(&own.0, name, bytes).map_err(Failure::Io)?;
        }
        let wait = WAIT.replace("@MARK@", MARK).replace("@NUMBERS@", &format!("{folder}/{NUMBERS}"));
        if let Some(Deep { stop, heads, .. }) = &deep {
            for (at, ((file, _), read)) in stop.chain.iter().zip(heads).enumerate() {
                if odd(&slashes(file)) || file.is_absolute() {
                    return Ok(None);
                }
                let mut copy = read.clone();
                if !copy.is_empty() && !copy.ends_with('\n') {
                    copy.push('\n');
                }
                if at + 1 == stop.chain.len() {
                    copy += &wait;
                }
                copy += &next(&folder, file);
                // 引擎先在输出文件夹里找，所以 \include{ch/one} 读到的是我们的副本
                let to = if at == 0 { Path::new(COPY) } else { file };
                put(&own.0, to, copy.as_bytes()).map_err(Failure::Io)?;
            }
        } else {
            let mut copy = preamble.to_vec();
            copy.extend(b"\\begin{document}\n");
            copy.extend(wait.bytes());
            copy.extend(SKIP.replace("@MAIN@", &format!("\"{name}\"")).bytes());
            fs::write(own.0.join(COPY), copy).map_err(Failure::Io)?;
        }

        let mut command = Command::new(engine.program());
        command
            .args(["-recorder", "-synctex=1", "-interaction=nonstopmode", "-file-line-error"])
            .args([format!("-jobname={stem}"), format!("-output-directory={folder}"), format!("{folder}/{COPY}")])
            .current_dir(dir)
            .env("max_print_line", "2000");
        let (started, since) = (SystemTime::now(), Instant::now());
        let held = process::hold(command, MARK, cancel)?;
        let (job, preamble) = (job.clone(), preamble.to_vec());
        let Some(held) = held else { return Ok(None) };
        let record = fs::read(own.0.join(format!("{stem}.fls"))).map_err(Failure::Io)?;
        let used = used(&String::from_utf8_lossy(&record), &folder);
        let state = State::read(stem, &given);
        Ok(Some(Self { held, job, own, preamble, started, since, given, state, used, others, deep }))
    }

    /// 停在正文开头，不是中间。
    pub fn at_start(&self) -> bool {
        self.deep.is_none()
    }

    /// 还能不能用来编译这份文档，`now` 是现在的情况；能就返回要告诉它什么。
    pub fn fits(&self, job: &Job, now: &Now) -> Option<Plan> {
        let dir = job.main.parent()?;
        let same = self.job == *job
            && self.since.elapsed() < OLD
            && preamble(&fs::read(&job.main).ok()?) == Some(&self.preamble)
            && self.others.iter().all(|source| source.same(dir));
        if !same {
            return None;
        }
        let read = |name: &Path| fs::read_to_string(dir.join(name)).ok();
        if let Some(deep) = &self.deep {
            let heads = deep.stop.chain.iter().zip(&deep.heads);
            for ((name, lines), old) in heads {
                if head(&read(name)?, *lines) != old {
                    return None;
                }
            }
            if deep.finished.iter().any(|(name, old)| read(name).as_ref() != Some(old)) {
                return None;
            }
        }
        let mut expected = now.guess.state.clone();
        let changes = self.state.changes(&mut expected)?;
        // 目录这类文件也变了：还没有读过就换成新的
        let is_aux = |name: &Path| name.extension().is_some_and(|x| x == "aux");
        if self.given.keys().any(|name| !is_aux(name) && !now.files.contains_key(name)) {
            return None;
        }
        let mut files = now.files.clone();
        let toc = job.main.with_extension("toc");
        if let Some((contents, toc)) = now.guess.contents.clone().zip(toc.file_name().map(PathBuf::from)) {
            // 只是估计的，换不了就算了，不对的话会再排一遍
            if self.deep.is_some() || !self.used.contains(&toc) {
                files.insert(toc, contents);
            }
        }
        files.retain(|name, bytes| !is_aux(name) && self.given.get(name) != Some(bytes));
        if files.keys().any(|name| self.used.contains(name)) {
            return None;
        }
        // 前面已经用旧的编号排好了。标签可能是拼出来的，所以只看最后一段
        let used = |deep: &Deep, key: &String| {
            let key = key.strip_suffix("@cref").unwrap_or(key);
            let part = key.rsplit([':', '-', '_', '.', '/', ' ']).next().unwrap_or(key);
            deep.heads.iter().chain(deep.finished.iter().map(|(_, text)| text)).any(|text| text.contains(part))
        };
        let wrong = |deep: &Deep| changes.keys.iter().any(|key| used(deep, key));
        (!self.deep.as_ref().is_some_and(wrong)).then_some(Plan { expected, changes, files })
    }

    /// 排后面的，`plan` 是 [`fits`](Self::fits) 给的。`None`：出错了，或者结果不可靠，要正常编译。
    pub fn finish(self, plan: Plan, now: &Now, cancel: &Cancel) -> Result<Option<Made>, Failure> {
        let Self { held, job, own, started, mut given, deep, .. } = self;
        let own = &own.0;
        let dir = job.main.parent().unwrap_or(Path::new(""));
        let out = dir.join(OUT);
        let stem = job.main.with_extension("");
        let stem = stem.file_name().unwrap_or_default().to_string_lossy();
        fs::write(own.join(NUMBERS), &plan.changes.code).map_err(Failure::Io)?;
        // 停在里面的文件，已经读过的部分在 `fits` 里比较过了
        let seen: Vec<_> = deep.iter().flat_map(|deep| &deep.stop.chain).map(|(name, _)| dir.join(name)).collect();
        let mut reached = job.main.clone();
        for (name, lines) in deep.iter().flat_map(|deep| &deep.stop.chain) {
            let text = fs::read_to_string(dir.join(name)).map_err(Failure::Io)?;
            // 每行一个 %，行号就和原来的一样
            let tail = "%\n".repeat(*lines) + &text[head(&text, *lines).len()..];
            reached = own.join(TAILS).join(name);
            put(&own.join(TAILS), name, tail.as_bytes()).map_err(Failure::Io)?;
        }
        for (name, bytes) in plan.files {
            put(own, &name, &bytes).map_err(Failure::Io)?;
            given.insert(name, bytes);
        }
        if !held.go(cancel)?.0 {
            return Ok(None);
        }
        let made = |end: &str| own.join(format!("{stem}.{end}"));
        let inputs = fs::read(made("fls")).map_err(Failure::Io)?;
        if !made("pdf").is_file() || stale(&String::from_utf8_lossy(&inputs), dir, &reached, &seen, started) {
            return Ok(None);
        }

        // 副本的名字换回原来的
        let main = job.main.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = slashes(own.strip_prefix(dir).unwrap_or(own));
        let mut names = vec![(format!("{folder}/{COPY}"), main)];
        let mut copies = HashSet::new();
        for (at, (name, _)) in deep.iter().flat_map(|deep| &deep.stop.chain).enumerate() {
            names.push((format!("{folder}/{TAILS}/{}", slashes(name)), slashes(name)));
            if at > 0 {
                names.push((format!("{folder}/{}", slashes(name)), slashes(name)));
                copies.insert(name.clone());
            }
        }
        let text = fs::read(made("log")).map_err(Failure::Io)?;
        let mut text = String::from_utf8_lossy(&text).into_owned();
        for (from, to) in &names {
            text = text.replace(from, to);
        }
        fs::write(made("log"), &text).map_err(Failure::Io)?;
        if deep.is_some() {
            let mut sync = vec![];
            let file = fs::File::open(made("synctex.gz")).map_err(Failure::Io)?;
            GzDecoder::new(file).read_to_end(&mut sync).map_err(Failure::Io)?;
            let file = fs::File::create(made("synctex.gz")).map_err(Failure::Io)?;
            let mut to = GzEncoder::new(file, Compression::fast());
            to.write_all(&unify(&sync, &names)).and_then(|()| to.finish().map(drop)).map_err(Failure::Io)?;
        }

        let mut after = carried(own).map_err(Failure::Io)?;
        after.retain(|name, _| !copies.contains(name));
        let changed: Vec<_> = after.iter().filter(|(name, bytes)| now.files.get(*name) != Some(bytes)).collect();
        // latexmk 不知道有这一遍，会以为以前的结果还是新的；没有记录它才会从头检查
        match fs::remove_file(out.join(format!("{stem}.fdb_latexmk"))) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(Failure::Io(e)),
            _ => {}
        }
        for (name, bytes) in &changed {
            put(&out, name, bytes).map_err(Failure::Io)?;
        }
        for end in ["synctex.gz", "log", "pdf"] {
            fs::rename(made(end), out.join(format!("{stem}.{end}"))).map_err(Failure::Io)?;
        }
        let place = |end: &str| Some(out.join(format!("{stem}.{end}")));
        // .aux 看的是意思：多引用一次同一篇文献，或者编号跟我们算的一样，都不用再编译
        let is_aux = |name: &Path| name.extension().is_some_and(|x| x == "aux");
        let moved = after.iter().filter(|(name, bytes)| !is_aux(name) && given.get(*name) != Some(bytes));
        let moved: Vec<_> = moved.map(|(name, _)| name).collect();
        let state = State::read(&stem, &after);
        let last = moved.is_empty() && state == plan.expected;
        // 引擎自己不读的，例如 .idx，是给别的程序的
        let used = used(&String::from_utf8_lossy(&inputs).replace("OUTPUT ", "- "), &folder);
        let again = !plan.expected.needs_others(&state) && moved.iter().all(|name| used.contains(*name));
        let problems = log::parse(&text, &job.main);
        let output = Output { ok: true, last, pdf: place("pdf"), log: place("log"), problems };
        Ok(Some(Made { output, again }))
    }
}

/// SyncTeX 里副本的名字换回原来的；同一个文件分成了两份的，合成一份。
fn unify(sync: &[u8], names: &[(String, String)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(sync.len());
    let (mut first, mut tags): (HashMap<String, String>, HashMap<Vec<u8>, String>) = Default::default();
    for line in sync.split_inclusive(|b| *b == b'\n') {
        if let Some(rest) = line.strip_prefix(b"Input:")
            && let Some(at) = rest.iter().position(|b| *b == b':')
        {
            let (tag, name) = (&rest[..at], String::from_utf8_lossy(&rest[at + 1..]).replace('\\', "/"));
            let found = names.iter().find(|(from, _)| name.trim_end().ends_with(from.as_str()));
            let Some((from, to)) = found else {
                out.extend(line);
                continue;
            };
            let name = name.trim_end().strip_suffix(from.as_str()).unwrap_or_default().to_owned() + to;
            let own = String::from_utf8_lossy(tag).into_owned();
            let one = first.entry(name.clone()).or_insert_with(|| own.clone()).clone();
            if one == own {
                out.extend(format!("Input:{own}:{name}\n").bytes());
            }
            tags.insert(tag.to_vec(), one);
            continue;
        }
        // 记录是一个字符，然后是文件的编号和行号
        let digits = line.iter().skip(1).take_while(|b| b.is_ascii_digit()).count();
        let record = digits > 0 && line.get(digits + 1) == Some(&b',') && b"[(hvxkg$rf".contains(&line[0]);
        match tags.get(line.get(1..=digits).unwrap_or_default()).filter(|_| record) {
            Some(tag) => {
                out.push(line[0]);
                out.extend(tag.bytes());
                out.extend(&line[digits + 1..]);
            }
            None => out.extend(line),
        }
    }
    out
}

/// 停下来以前读过的文件，在引擎启动以后改过，不算 `seen`。`next` 是停下来以后读的第一个。
fn stale(record: &str, dir: &Path, next: &Path, seen: &[PathBuf], started: SystemTime) -> bool {
    let plain = |path: PathBuf| path.components().filter(|c| *c != Component::CurDir).collect::<PathBuf>();
    let next = plain(next.to_owned());
    let own = dir.join("");
    let inputs = record.lines().filter_map(|line| line.strip_prefix("INPUT ")).map(|name| plain(dir.join(name)));
    let mut reached = false;
    let early = inputs.take_while(|path| {
        reached = *path == next;
        !reached
    });
    // 自己写的文件（导言区的副本、.aux）当然是新的
    let changed = early
        .filter(|path| !path.strip_prefix(&own).is_ok_and(|rest| rest.components().any(|c| c.as_os_str() == FOLDER)))
        .filter(|path| !seen.contains(path))
        .any(|path| modified(&path).is_some_and(|time| time > started));
    changed || !reached
}

#[cfg(test)]
mod tests {
    use super::{Source, preamble, recorded, unify};

    #[test]
    fn finds_the_preamble() {
        let text = b"\\documentclass{a}\n% \\begin{document}\n50\\% \\begin{document}x";
        assert_eq!(preamble(text), Some(&text[..text.len() - 17]));
        assert_eq!(preamble(b"\\input{setup}\n"), None);
    }

    #[test]
    fn synctex_names_the_real_files() {
        let sync = b"SyncTeX Version:1\nInput:1:/d/./out/s/copy\nInput:2:/d/./out/s/tail/a.tex\nInput:3:/d/b.tex\n\
            [1,2:3,4:5,6,7\nx2,9:1,1\nx3,9:1,1\n!22\n";
        let names = [("out/s/copy", "a.tex"), ("out/s/tail/a.tex", "a.tex")];
        let names = names.map(|(from, to)| (from.to_owned(), to.to_owned()));
        let expected = "SyncTeX Version:1\nInput:1:/d/./a.tex\nInput:3:/d/b.tex\n\
            [1,2:3,4:5,6,7\nx1,9:1,1\nx3,9:1,1\n!22\n";
        assert_eq!(String::from_utf8(unify(sync, &names)).unwrap(), expected);
    }

    #[test]
    fn finds_what_other_programs_read() {
        let record = "# Fdb version 4\n[\"bibtex out/a\"] 1 \"out/a.aux\"\n  \"./refs.bib\" 1 2 abc \"\"\n  \
            \"out/a.aux\" 1 2 abc \"lualatex\"\n  (generated)\n  \"out/a.bbl\"\n[\"lualatex\"] 1 \"a.tex\"\n  \
            \"a.tex\" 1 2 abc \"\"\n";
        assert_eq!(
            recorded(record, "lualatex", "out"),
            Some(vec![Source { name: "./refs.bib".to_owned(), time: 1., size: 2 }])
        );
        assert_eq!(recorded("", "lualatex", "out"), None);
    }
}
