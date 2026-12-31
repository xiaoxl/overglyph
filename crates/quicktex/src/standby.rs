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
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use host::process::{self, Cancel, Failure, Held};
use host::tools;

use crate::notes::{note, seconds};
use crate::numbers::{Changes, Guess, State};
use crate::outside::{self, Others, Tool};
use crate::scan::Scan;
use crate::stops::{Deep, head};
use crate::texts::{Texts, plain};
use crate::{Job, OUT, Output, log};

/// 等着的引擎用的文件夹，在输出文件夹里面。每个引擎在里面还有自己的一个。
const FOLDER: &str = "standby";

/// 导言区的副本；日志里会出现它的名字，行号和主文件的一样。不叫 `.tex`，在项目里查找时才不会找到它。引擎打开着它，所以不能直接用原来的文件：Windows 上会存不了盘。
const COPY: &str = "overglyph-standby.aux";

/// 唤醒之前写好的、变了的编号。
const NUMBERS: &str = "overglyph-numbers.aux";

/// 让 `hyperref` 以后再读书签的代码。它读了这个，才是真的推迟了。
const LATER: &str = "overglyph-later.aux";

/// 唤醒以后要读的书签，不带 `.out`。引擎已经打开了原来的 `.out` 来写。
const BOOKMARKS: &str = "overglyph-bookmarks";

/// 后面的文字放在自己文件夹里的这里，唤醒之前才写：可能还没有存盘。
const TAILS: &str = "overglyph-tail";

/// 别的程序占着文件时最多等这么久。
const PATIENCE: Duration = Duration::from_secs(3);

/// 引擎说出这个，就是准备好了。
const MARK: &str = "OVERGLYPH-STANDBY-READY";

/// 等得再久就不用了：`\today` 可能已经不对。
const OLD: Duration = Duration::from_secs(3600);

/// 等一行输入，再读变了的编号。
const WAIT: &str = r"\scrollmode\immediate\write16{@MARK@}\read-1 to\OGa\nonstopmode
\csname @@input\expandafter\endcsname\detokenize{@NUMBERS@} %
";

/// 写在 `\begin{document}` 前面，同一行。没有用 `hyperref`，或者 LaTeX 太旧，就什么都不做。
/// `\bibcite` 过了 `\begin{document}` 就不能用了，它用的 `\@newl@bel` 也是，所以记下来。
const DEFER: &str = r"\ifdefined\AddToHook\AddToHook{begindocument/before}{\global\let\OGc\bibcite\global\expandafter\let\expandafter\OGn\csname @newl@bel\endcsname}\fi\ifdefined\ReadBookmarks\ifx\ReadBookmarks\relax\else\ifdefined\AddToHookNext\csname @@input\expandafter\endcsname\detokenize{@LATER@} \fi\fi\fi";

/// [`LATER`] 的内容。`\ReadBookmarks` 先读 `.out`，再打开它来写；现在只做后一半，唤醒以后由 `\OGl` 做前一半。
/// XeTeX 的书签是 `\special`，插在正文里会影响间距，所以等到输出下一页时才放。
const DEFERRED: &str = r"\begingroup\catcode64=11 \endlinechar=-1
\global\let\OGr\ReadBookmarks
\gdef\ReadBookmarks{\let\OGi\pdf@ifdraftmode\let\pdf@ifdraftmode\@firstoftwo\OGr\let\pdf@ifdraftmode\OGi}
\gdef\OGk{\begingroup\def\jobname{@BOOKMARKS@}\let\OGw\WriteBookmarks\global\let\WriteBookmarks\relax
\Hy@CatcodeWrapper\OGr\global\let\WriteBookmarks\OGw\endgroup}
\ifdefined\XeTeXversion\global\csname newbox\endcsname\OGx
\gdef\OGl{\global\setbox\OGx\hbox{\OGk}\AddToHookNext{shipout/foreground}{\unhbox\OGx}}
\else\global\let\OGl\OGk\fi
\endgroup
";

/// 读后面的文字。
const NEXT: &str = r"\csname @@input\expandafter\endcsname\detokenize{@TAIL@} %
";

/// 停在开头时接在 [`WAIT`] 后面：读整个主文件，跳过 `\begin{document}` 和以前的部分。
/// 读整个文件，报错的行号和 SyncTeX 才是对的。`\begin` 可能是导言区里别的环境，所以要一个个看。
const SKIP: &str = r"\long\def\OGs#1\begin#2{\def\OGa{#2}\ifx\OGa\OGb\expandafter\OGd\else\expandafter\OGs\fi}%
\def\OGb{document}\def\OGd{\ignorespaces}%
\expandafter\expandafter\expandafter\OGs\csname @@input\expandafter\endcsname\detokenize{@MAIN@} %
";

/// 编译开始时的源码。以后再读，可能已经改了，或者正写到一半。
pub(crate) struct Seen {
    /// 主文件。
    pub text: Vec<u8>,
    pub scan: Option<Arc<Scan>>,
    pub texts: Texts,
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
    /// 停下来以前已经读过的，换掉也没有用了。
    used: HashSet<PathBuf>,
    /// 已经打开来写的，里面原来是什么都没有关系了。
    opened: HashSet<PathBuf>,
    /// 书签等到唤醒以后才读。
    later: bool,
    /// 停下来以前读过的、我们给它的副本：那时还没有存盘。
    early: Vec<(PathBuf, String)>,
    /// 停下来以前直接读的文件。
    inputs: HashSet<PathBuf>,
    /// 其中不是 TeX 自己带的，读的时候是什么时间。
    times: HashMap<PathBuf, Option<SystemTime>>,
    /// 放进它的文件夹里的副本。
    copied: Vec<PathBuf>,
    deep: Option<Deep>,
}

/// 现在的情况。
pub(crate) struct Now {
    /// 输出文件夹里下一遍要读的文件。
    pub files: HashMap<PathBuf, Vec<u8>>,
    /// 这一遍排出来应该是什么样子。
    pub guess: Guess,
    /// 要排的源码。
    pub texts: Texts,
}

/// 要告诉引擎什么。
pub(crate) struct Plan {
    /// 它照着排的编号，排出来的也是这样就对了。
    expected: State,
    changes: Changes,
    /// 引擎已经打开来写的，只记下来。
    opened: HashMap<PathBuf, Vec<u8>>,
    /// 换成新的文件。
    files: HashMap<PathBuf, Vec<u8>>,
}

/// 排得怎么样。
pub(crate) enum Finished {
    Made(Made),
    /// 有这些错误，没有要这一遍。
    Held(Vec<log::Problem>),
    /// 结果不可靠。
    Doubtful,
}

/// 排好的一遍。
pub(crate) struct Made {
    /// 它的 [`last`](Output::last) 是真的：排出来的跟读进去的一致，也没有程序要运行。
    pub output: Output,
    /// 跟读进去的一致，只要 [`tools`](Self::tools) 的结果不变就是最后的。
    pub settled: bool,
    /// 要重新运行这些程序。`None`：不知道该怎么办，要由 `latexmk` 处理。
    pub tools: Option<Vec<Tool>>,
    /// 直接读的文件，不算我们给它的副本。
    pub inputs: HashSet<PathBuf>,
    /// 什么时候开始排的。
    pub begun: SystemTime,
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = patient(|| fs::remove_dir_all(&self.0));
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
    name.starts_with("overglyph-")
        || [".pdf", ".log", ".synctex.gz", ".synctex", ".synctex(busy)", ".fls", ".fdb_latexmk", ".blg", ".ilg", ".xdv"]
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
                found.insert(path, patient(|| fs::read(entry.path()))?);
            }
        }
    }
    Ok(found)
}

/// 只写不读的：`biblatex` 告诉别的程序该做什么，宏包只看有没有这个文件。
fn is_note(name: &Path) -> bool {
    name.to_string_lossy().ends_with(".run.xml")
}

/// Windows 上，杀毒软件和网盘会在别的程序刚写完文件时打开它看，这时换不了也删不掉。等一会儿就好，不值得从头再排一遍。
pub(crate) fn patient<R>(mut act: impl FnMut() -> io::Result<R>) -> io::Result<R> {
    let begun = Instant::now();
    loop {
        let result = act();
        // 32 和 33：别的程序正在用
        let busy = |e: &io::Error| {
            cfg!(windows) && (e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(32 | 33)))
        };
        match &result {
            Err(e) if busy(e) && begun.elapsed() < PATIENCE => std::thread::sleep(Duration::from_millis(20)),
            Err(e) if busy(e) => {
                note(format!("another program keeps a file in use: {e}"));
                return result;
            }
            _ => {
                if begun.elapsed() > Duration::from_millis(15) {
                    note(format!("waited {} for a file another program was using", seconds(begun.elapsed())));
                }
                return result;
            }
        }
    }
}

fn put(dir: &Path, name: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    patient(|| fs::write(&path, bytes))
}

fn copy(dir: &Path, name: &Path, text: &str) -> io::Result<()> {
    // 有同名的文件夹时放不下不带 .tex 的，排完会看它有没有读到
    places(name).filter(|place| !dir.join(place).is_dir()).try_for_each(|place| put(dir, &place, text.as_bytes()))
}

/// TeX 自己带的，几百个，几乎不会变；真的变了，排完以后 [`stale`] 会看出来。
fn is_installed(path: &Path) -> bool {
    path.components().any(|part| {
        let part = part.as_os_str().to_string_lossy();
        ["texmf-dist", "texmf-var", "texmf-config", "miktex"].iter().any(|name| part.eq_ignore_ascii_case(name))
    })
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// 清掉程序突然结束时没有收拾好的。
pub(crate) fn sweep(job: &Job) {
    outside::sweep(&job.main.with_file_name(OUT).join(FOLDER), OLD);
}

fn next(folder: &str, name: &Path) -> String {
    NEXT.replace("@TAIL@", &format!("\"{folder}/{TAILS}/{}\"", slashes(name)))
}

/// 记录里 `kind` 是这个的、`folder` 里的文件。
fn used(record: &str, kind: &str, folder: &str) -> HashSet<PathBuf> {
    let names = record.lines().filter_map(|line| line.strip_prefix(kind));
    let inside = names.filter_map(|name| {
        let name = name.replace('\\', "/");
        name.split_once(&format!("{folder}/")).map(|(_, rest)| PathBuf::from(rest))
    });
    inside.collect()
}

/// 记录里直接读的文件，不算 `folder` 里的。
fn direct(record: &str, dir: &Path, folder: &str) -> HashSet<PathBuf> {
    let names = record.lines().filter_map(|line| line.strip_prefix("INPUT "));
    let outside = names.filter(|name| !name.replace('\\', "/").contains(&format!("{folder}/")));
    outside.map(|name| plain(&dir.join(name))).collect()
}

/// 副本放在哪里。`\input{two}` 在输出文件夹里只找 `two`，不会加上 `.tex`。
fn places(name: &Path) -> impl Iterator<Item = PathBuf> {
    let short = name.extension().is_some_and(|x| x == "tex").then(|| name.with_extension(""));
    [name.to_owned()].into_iter().chain(short)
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
        let defer = DEFER.replace("@LATER@", &format!("{folder}/{LATER}"));
        let later = DEFERRED.replace("@BOOKMARKS@", &format!("{folder}/{BOOKMARKS}"));
        fs::write(own.0.join(LATER), later).map_err(Failure::Io)?;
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
                if at == 0 && copy.as_bytes().starts_with(preamble) {
                    copy.insert_str(preamble.len(), &defer);
                }
                // 引擎先在输出文件夹里找，所以 \include{ch/one} 读到的是我们的副本
                if at == 0 {
                    put(&own.0, Path::new(COPY), copy.as_bytes()).map_err(Failure::Io)?;
                } else {
                    for place in places(file) {
                        put(&own.0, &place, copy.as_bytes()).map_err(Failure::Io)?;
                    }
                }
            }
        } else {
            let mut copy = preamble.to_vec();
            copy.extend(defer.bytes());
            copy.extend(b"\\begin{document}\n");
            copy.extend(wait.bytes());
            copy.extend(SKIP.replace("@MAIN@", &format!("\"{folder}/{TAILS}/{name}\"")).bytes());
            fs::write(own.0.join(COPY), copy).map_err(Failure::Io)?;
        }

        let inside = |name: &Path| {
            Path::new(name) == job.main.file_name().unwrap_or_default()
                || deep.iter().flat_map(|deep| &deep.stop.chain).any(|(file, _)| file == name)
        };
        // 还没存盘的，引擎先在自己的文件夹里找到我们的副本
        let mut copied = vec![];
        for (name, text) in seen.texts.unsaved.iter().filter(|(name, _)| !inside(name)) {
            copy(&own.0, name, text).map_err(Failure::Io)?;
            copied.push(name.clone());
        }

        let mut command = tools::command(engine.program());
        command
            .args(["-recorder", "-synctex=1", "-interaction=nonstopmode", "-file-line-error"])
            .args([format!("-jobname={stem}"), format!("-output-directory={folder}"), format!("{folder}/{COPY}")])
            .current_dir(dir)
            .env("max_print_line", "2000");
        let (started, since) = (SystemTime::now(), Instant::now());
        let held = process::hold(command, MARK, cancel)?;
        let (job, preamble) = (job.clone(), preamble.to_vec());
        let held = match held {
            Ok(held) => held,
            Err(said) => {
                note(format!("{} stopped before it was ready:\n{said}", engine.program()));
                return Ok(None);
            }
        };
        let record = patient(|| fs::read(own.0.join(format!("{stem}.fls")))).map_err(Failure::Io)?;
        let record = String::from_utf8_lossy(&record);
        let (used, mut opened) = (used(&record, "INPUT ", &folder), used(&record, "OUTPUT ", &folder));
        opened.retain(|name| !used.contains(name));
        let early = copied.iter().filter(|name| places(name).any(|place| used.contains(&place)));
        let early = early.map(|name| (name.clone(), seen.texts.unsaved[name].clone())).collect();
        let inputs = direct(&record, dir, &folder);
        // 准备的时候又改了的，不知道读到的是哪一份
        let time = |path: &PathBuf| modified(path).filter(|time| *time <= started);
        let times = inputs.iter().filter(|path| !is_installed(path)).map(|path| (path.clone(), time(path))).collect();
        let later = used.contains(Path::new(LATER));
        let state = State::read(stem, &given);
        Ok(Some(Self {
            held,
            job,
            own,
            preamble,
            started,
            since,
            given,
            state,
            used,
            opened,
            later,
            early,
            inputs,
            times,
            copied,
            deep,
        }))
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
            && preamble(&now.texts.bytes(Path::new(job.main.file_name()?))?) == Some(&self.preamble);
        if !same {
            note("the waiting engine does not fit: the preamble or the job changed");
            return None;
        }
        let read = |name: &Path| now.texts.text(name);
        // 前面读过的又改了，不管存没存
        if self.early.iter().any(|(name, old)| read(name).as_ref() != Some(old))
            || now.texts.unsaved.keys().any(|name| self.inputs.contains(&dir.join(name)))
        {
            return None;
        }
        if let Some((path, _)) = self.times.iter().find(|(path, time)| modified(path) != **time) {
            note(format!("the waiting engine does not fit: it has read an old {}", path.display()));
            return None;
        }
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
        let bookmarks = bookmarks(job);
        let deferred = |name: &Path| self.later && name == bookmarks;
        let toc = PathBuf::from(job.main.with_extension("toc").file_name()?);
        for (name, guess) in [(toc, &now.guess.contents), (bookmarks.clone(), &now.guess.bookmarks)] {
            // 只是估计的，换不了就算了，不对的话会再排一遍
            if let Some(guess) = guess.clone().filter(|_| !self.used.contains(&name) || deferred(&name)) {
                files.insert(name, guess);
            }
        }
        // 推迟了的书签总要写出来
        files.retain(|name, bytes| {
            !is_aux(name) && !is_note(name) && (deferred(name) || self.given.get(name) != Some(bytes))
        });
        if files.keys().any(|name| self.used.contains(name) && !deferred(name)) {
            return None;
        }
        let opened = files.extract_if(|name, _| self.opened.contains(name) && !deferred(name)).collect();
        // 前面已经用旧的编号排好了。标签可能是拼出来的，所以只看最后一段
        let used = |deep: &Deep, key: &String| {
            let key = key.strip_suffix("@cref").unwrap_or(key);
            let part = key.rsplit([':', '-', '_', '.', '/', ' ']).next().unwrap_or(key);
            deep.heads.iter().chain(deep.finished.iter().map(|(_, text)| text)).any(|text| text.contains(part))
        };
        let wrong = |deep: &Deep| changes.keys.iter().any(|key| used(deep, key));
        (!self.deep.as_ref().is_some_and(wrong)).then_some(Plan { expected, changes, opened, files })
    }

    /// 排后面的，`plan` 是 [`fits`](Self::fits) 给的。`allow`：有错误时，看这些错误能不能接受。
    pub fn finish(
        self,
        plan: Plan,
        now: &Now,
        others: &Others,
        allow: &dyn Fn(&[log::Problem]) -> bool,
        cancel: &Cancel,
    ) -> Result<Finished, Failure> {
        let Self { held, job, own, started, mut given, later, copied, deep, .. } = self;
        let own = &own.0;
        let dir = job.main.parent().unwrap_or(Path::new(""));
        let out = dir.join(OUT);
        let stem = job.main.with_extension("");
        let stem = stem.file_name().unwrap_or_default().to_string_lossy();
        let numbers = plan.changes.code + if later { "\\OGl %\n" } else { "" };
        fs::write(own.join(NUMBERS), numbers).map_err(Failure::Io)?;
        let bookmarks = bookmarks(&job);
        // 停在里面的文件，已经读过的部分在 `fits` 里比较过了
        let main = PathBuf::from(job.main.file_name().unwrap_or_default());
        let chain = deep.as_ref().map_or_else(|| vec![(main, 0)], |deep| deep.stop.chain.clone());
        let seen: Vec<_> = chain.iter().map(|(name, _)| dir.join(name)).collect();
        let mut reached = job.main.clone();
        for (name, lines) in &chain {
            let Some(bytes) = now.texts.bytes(name) else { return Ok(Finished::Doubtful) };
            // 每行一个 %，行号就和原来的一样
            let start = bytes.split_inclusive(|b| *b == b'\n').take(*lines).map(<[u8]>::len).sum::<usize>();
            let tail = [&b"%\n".repeat(*lines), &bytes[start..]].concat();
            reached = own.join(TAILS).join(name);
            put(&own.join(TAILS), name, &tail).map_err(Failure::Io)?;
        }
        let inside = |name: &Path| chain.iter().any(|(file, _)| file == name);
        let unsaved = || now.texts.unsaved.iter().filter(|(name, _)| !inside(name));
        for name in copied.iter().filter(|name| !now.texts.unsaved.contains_key(*name)) {
            for place in places(name) {
                let _ = fs::remove_file(own.join(place));
            }
        }
        for (name, text) in unsaved() {
            copy(own, name, text).map_err(Failure::Io)?;
        }
        for (name, bytes) in plan.files {
            let to = if later && name == bookmarks { Path::new(BOOKMARKS).with_extension("out") } else { name.clone() };
            put(own, &to, &bytes).map_err(Failure::Io)?;
            given.insert(name, bytes);
        }
        given.extend(plan.opened);
        let begun = SystemTime::now();
        let ok = held.go(cancel)?.0;
        let made = |end: &str| own.join(format!("{stem}.{end}"));
        let inputs = patient(|| fs::read(made("fls"))).map_err(Failure::Io)?;
        let record = String::from_utf8_lossy(&inputs);
        let whole = made("pdf").is_file();
        let old = stale(&record, dir, &reached, &seen, started);
        if ok && !whole || old {
            note(format!("the pass is not reliable: finished {ok}, PDF {whole}, stale {old}"));
            return Ok(Finished::Doubtful);
        }
        let read = direct(&record, dir, &slashes(own.strip_prefix(dir).unwrap_or(own)));
        if now.texts.unsaved.keys().any(|name| read.contains(&dir.join(name))) {
            // 没有读到我们的副本，排的是存盘的
            return Ok(Finished::Doubtful);
        }

        // 副本的名字换回原来的
        let main = job.main.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = slashes(own.strip_prefix(dir).unwrap_or(own));
        let mut names = vec![(format!("{folder}/{COPY}"), main)];
        names.extend(chain.iter().map(|(name, _)| (format!("{folder}/{TAILS}/{}", slashes(name)), slashes(name))));
        // 长的名字在前面，`two` 才不会先把 `two.tex` 换掉一半
        let copies: Vec<_> = chain[1..].iter().map(|(name, _)| name).chain(unsaved().map(|(name, _)| name)).collect();
        for name in &copies {
            names.extend(places(name).map(|place| (format!("{folder}/{}", slashes(&place)), slashes(name))));
        }
        let copies: HashSet<_> = copies.into_iter().chain(&copied).flat_map(|name| places(name)).collect();
        let text = patient(|| fs::read(made("log"))).map_err(Failure::Io)?;
        let mut text = String::from_utf8_lossy(&text).into_owned();
        for (from, to) in &names {
            text = text.replace(from, to);
        }
        patient(|| fs::write(made("log"), &text)).map_err(Failure::Io)?;
        let mut problems = log::parse(&text, &job.main);
        if !ok {
            let stopped = ["Emergency stop", "Fatal error occurred"].iter().any(|sign| text.contains(sign));
            problems.retain(|problem| problem.level == log::Level::Error);
            if !whole || stopped || problems.is_empty() || !allow(&problems) {
                return Ok(Finished::Held(problems));
            }
            problems = log::parse(&text, &job.main);
        }
        let mut sync = vec![];
        let file = patient(|| fs::File::open(made("synctex.gz"))).map_err(Failure::Io)?;
        GzDecoder::new(file).read_to_end(&mut sync).map_err(Failure::Io)?;
        let file = patient(|| fs::File::create(made("synctex.gz"))).map_err(Failure::Io)?;
        let mut to = GzEncoder::new(file, Compression::fast());
        to.write_all(&unify(&sync, &names)).and_then(|()| to.finish().map(drop)).map_err(Failure::Io)?;

        let mut after = carried(own).map_err(Failure::Io)?;
        after.retain(|name, _| !copies.contains(name));
        let changed: Vec<_> = after.iter().filter(|(name, bytes)| now.files.get(*name) != Some(bytes)).collect();
        // latexmk 不知道有这一遍，会以为以前的结果还是新的；没有记录它才会从头检查
        match patient(|| fs::remove_file(out.join(format!("{stem}.fdb_latexmk")))) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(Failure::Io(e)),
            _ => {}
        }
        for (name, bytes) in &changed {
            put(&out, name, bytes).map_err(Failure::Io)?;
        }
        for end in ["synctex.gz", "log", "pdf"] {
            patient(|| fs::rename(made(end), out.join(format!("{stem}.{end}")))).map_err(Failure::Io)?;
        }
        let place = |end: &str| Some(out.join(format!("{stem}.{end}")));
        // .aux 看的是意思：多引用一次同一篇文献，或者编号跟我们算的一样，都不用再编译
        let is_aux = |name: &Path| name.extension().is_some_and(|x| x == "aux");
        let moved =
            after.iter().filter(|(name, bytes)| !is_aux(name) && !is_note(name) && given.get(*name) != Some(bytes));
        let moved: Vec<_> = moved.map(|(name, _)| name).collect();
        let state = State::read(&stem, &after);
        let before = State::read(&stem, &now.files);
        let used = used(&String::from_utf8_lossy(&inputs), "INPUT ", &folder);
        // 哪个程序的输入
        let tool = |name: &Path| match name.extension()?.to_str()? {
            _ if name.file_stem() != job.main.file_stem() => None,
            "idx" => Some(Tool::Makeindex),
            "bcf" => Some(Tool::Biber),
            _ => None,
        };
        let known = |name: &Path| tool(name).filter(|tool| others.has(*tool)).is_some();
        // 上次的结果以后才变的，那个程序还没有读过
        let mut tools: Vec<_> = changed.iter().filter_map(|(name, _)| tool(name)).collect();
        if before.needs_bibtex(&state) {
            tools.push(Tool::Bibtex);
        }
        // 引擎自己不读的，是给别的程序的；主文件的 .aux 没有提到的 .aux 也是
        let odd = moved.iter().any(|name| !known(name) && !used.contains(*name) && !(later && **name == bookmarks))
            || changed.iter().any(|(name, _)| is_aux(name) && !state.has_read(name))
            || before.other_bibtex(&state)
            || tools.iter().any(|tool| !others.has(*tool));
        let settled = !odd && plan.expected.same_text(&state) && moved.iter().all(|name| known(name));
        if settled {
            // 书签换过了，它拿来比较的还是旧的
            problems.retain(|problem| !problem.message.contains("has changed") || !problem.message.contains(".out"));
        }
        let last = settled && tools.is_empty();
        let output = Output { ok, last, pdf: place("pdf"), log: place("log"), problems, why: None };
        Ok(Finished::Made(Made { output, settled, tools: (!odd).then_some(tools), inputs: read, begun }))
    }
}

/// `hyperref` 的书签文件叫什么。
fn bookmarks(job: &Job) -> PathBuf {
    job.main.with_extension("out").file_name().map(PathBuf::from).unwrap_or_default()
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
    let next = plain(next);
    let own = dir.join("");
    let inputs = record.lines().filter_map(|line| line.strip_prefix("INPUT ")).map(|name| plain(&dir.join(name)));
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
    use super::{preamble, unify};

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
}
