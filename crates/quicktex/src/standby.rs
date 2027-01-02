//! An engine that has read the packages and stands by, stopped in the body.
//!
//! Every build has to read all packages again, and for short documents most of the time goes there. So have the engine
//! read the preamble ahead of time and do what `\begin{document}` has to do (read the last pass's `.aux`; some packages
//! only load fonts at this point), then stop and wait. Only when a build is needed does it read the rest.
//!
//! It can stop at the start of the body, or typeset the earlier part first and stop before the place being edited
//! (`stops`).
//!
//! It writes everything in its own folder and doesn't touch the previous results. If the old and new `.aux` are the
//! same after typesetting, this pass is the final result. Whenever in doubt, it is treated as unusable and we go back
//! to a normal build.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use runner::process::{self, Cancel, Failure, Held};

use crate::notes::{note, seconds};
use crate::numbers::{Changes, Guess, State};
use crate::outside::{self, Others, Tool};
use crate::rc::{SEPARATOR, Start};
use crate::scan::Scan;
use crate::stops::{Deep, head};
use crate::texts::{Texts, plain};
use crate::{Job, Output, PRIVATE, log};

/// How the names of our own files begin.
const OURS: &str = "quicktex-";

/// Where earlier versions put the engines' folders, and how their other files began.
const BEFORE: (&str, &str) = ("standby", "overglyph-");

/// The copy of the preamble; its name shows up in the log, with the same line numbers as the main file. It isn't called
/// `.tex`, so searches in the project don't find it. The engine keeps it open, so the original file can't be used
/// directly: on Windows it couldn't be saved.
const COPY: &str = "quicktex-standby.aux";

/// The changed numbers, written before waking the engine.
const NUMBERS: &str = "quicktex-numbers.aux";

/// Code that makes `hyperref` read the bookmarks later. They are only really deferred once the engine has read this.
const LATER: &str = "quicktex-later.aux";

/// The bookmarks to read after waking, without `.out`. The engine has already opened the original `.out` for writing.
const BOOKMARKS: &str = "quicktex-bookmarks";

/// The rest of the text goes here in the engine's own folder, written only just before waking: it may not be saved yet.
const TAILS: &str = "quicktex-tail";

/// Wait at most this long when another program is holding a file.
const PATIENCE: Duration = Duration::from_secs(3);

/// When the engine says this, it is ready.
const MARK: &str = "QUICKTEX-STANDBY-READY";

/// Don't use it after waiting longer than this: `\today` may be wrong by then.
const OLD: Duration = Duration::from_secs(3600);

/// Waits for a line of input, then reads the changed numbers.
const WAIT: &str = r"\OGo\scrollmode\immediate\write16{@MARK@}\read-1 to\OGa\nonstopmode
\csname @@input\expandafter\endcsname\detokenize{@NUMBERS@} %
";

/// Written before `\begin{document}`, on the same line. Does nothing without `hyperref` or if LaTeX is too old.
/// `\bibcite` can't be used after `\begin{document}`, and neither can the `\@newl@bel` it uses, so save them.
const DEFER: &str = r"\ifdefined\AddToHook\AddToHook{begindocument/before}{\global\let\OGc\bibcite\global\expandafter\let\expandafter\OGn\csname @newl@bel\endcsname}\fi\ifdefined\ReadBookmarks\ifx\ReadBookmarks\relax\else\ifdefined\AddToHookNext\csname @@input\expandafter\endcsname\detokenize{@LATER@} \fi\fi\fi";

/// The contents of [`LATER`]. `\ReadBookmarks` first reads the `.out`, then opens it for writing; for now only the
/// second half is done, and `\OGl` does the first half after waking. XeTeX bookmarks are `\special`s, which would
/// affect spacing if inserted in the body, so they are only placed when the next page is output.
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

/// Written before [`DEFER`]. With `ignorenonframetext`, which Quarto and Pandoc use, `beamer` takes the tokens between
/// two frames one by one and throws them away, our own code too. So let it know `\OGo`, which stops that; `\OGp` and
/// `\OGq` go on with it when the rest of the text is read. In other documents they do nothing.
const SLIDES: &str = r"\begingroup\catcode64=11 \gdef\OGz{}\gdef\OGo{\OGz}\global\let\OGp\relax\global\let\OGq\ignorespaces\ifdefined\beamer@treat\gdef\OGy{\gdef\OGp{\expandafter\expandafter\expandafter\beamer@outsidemode}\global\let\OGq\beamer@outsidemode}\global\let\OGt\beamer@treat\gdef\beamer@treat{\ifx\beamer@nexttoken\OGo\let\next\OGy\expandafter\next\else\expandafter\OGt\fi}\fi\endgroup";

/// Reads the rest of the text.
const NEXT: &str = r"\OGp\csname @@input\expandafter\endcsname\detokenize{@TAIL@} %
";

/// Follows [`WAIT`] when stopped at the start: reads the whole main file, skipping `\begin{document}` and everything
/// before it. Only by reading the whole file are error line numbers and SyncTeX right. A `\begin` may belong to another
/// environment in the preamble, so they have to be checked one by one.
const SKIP: &str = r"\long\def\OGs#1\begin#2{\def\OGa{#2}\ifx\OGa\OGb\expandafter\OGd\else\expandafter\OGs\fi}%
\def\OGb{document}\def\OGd{\OGq}%
\expandafter\expandafter\expandafter\OGs\csname @@input\expandafter\endcsname\detokenize{@MAIN@} %
";

/// The source at the start of the build. Reading it later might get a changed or half-written version.
pub(crate) struct Seen {
    /// The main file.
    pub text: Vec<u8>,
    pub scan: Option<Arc<Scan>>,
    pub texts: Texts,
}

/// An engine waiting for the body.
pub(crate) struct Standby {
    held: Held,
    job: Job,
    start: Start,
    /// Its own folder, deleted after use.
    own: Folder,
    /// The preamble it read.
    preamble: Vec<u8>,
    /// When it was started, used to see whether files it read have changed since.
    started: SystemTime,
    since: Instant,
    /// The `.aux` and similar files put in its folder, some of which it has already read.
    given: HashMap<PathBuf, Vec<u8>>,
    /// The numbers it read.
    state: State,
    /// Already read before the stop, so replacing them no longer helps.
    used: HashSet<PathBuf>,
    /// Already opened for writing, so what was in them no longer matters.
    opened: HashSet<PathBuf>,
    /// The bookmarks are only read after waking.
    later: bool,
    /// Copies we gave it that were read before the stop: they weren't saved at that time.
    early: Vec<(PathBuf, String)>,
    /// Files read directly before the stop.
    inputs: HashSet<PathBuf>,
    /// The modification times, when read, of those that don't come with TeX.
    times: HashMap<PathBuf, Option<SystemTime>>,
    /// The copies put in its folder.
    copied: Vec<PathBuf>,
    deep: Option<Deep>,
}

/// The current state.
pub(crate) struct Now {
    /// The files in the output folder that the next pass reads.
    pub files: HashMap<PathBuf, Vec<u8>>,
    /// What this pass should produce.
    pub guess: Guess,
    /// The source to typeset.
    pub texts: Texts,
}

/// What to tell the engine.
pub(crate) struct Plan {
    /// The numbers it typesets with; if the output has the same ones, it is right.
    expected: State,
    changes: Changes,
    /// Those the engine has already opened for writing; only noted.
    opened: HashMap<PathBuf, Vec<u8>>,
    /// Files to replace with new ones.
    files: HashMap<PathBuf, Vec<u8>>,
}

/// How typesetting went.
pub(crate) enum Finished {
    Made(Made),
    /// There were these errors, and the pass was discarded.
    Held(Vec<log::Problem>),
    /// The result is not reliable.
    Doubtful,
}

/// A finished pass.
pub(crate) struct Made {
    /// Its [`last`](Output::last) is true if what was typeset agrees with what was read and no program has to run.
    pub output: Output,
    /// It agrees with what was read; it is final as long as the results of [`tools`](Self::tools) don't change.
    pub settled: bool,
    /// Programs that must run again. `None`: we don't know what to do, and `latexmk` has to handle it.
    pub tools: Option<Vec<Tool>>,
    /// Files read directly, not counting the copies we gave it.
    pub inputs: HashSet<PathBuf>,
    /// When typesetting started.
    pub begun: SystemTime,
}

struct Folder(PathBuf);

/// How many engines' folders there are now.
static FOLDERS: AtomicUsize = AtomicUsize::new(0);

impl Folder {
    fn new(path: PathBuf) -> Self {
        FOLDERS.fetch_add(1, Ordering::Relaxed);
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = patient(|| fs::remove_dir_all(&self.0));
        FOLDERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Engines end in the background. Before the program itself ends, drop all sessions and call this to wait until their
/// engines are really gone and have left nothing behind, or until `most` has passed.
pub fn wait_ended(most: Duration) {
    let begun = Instant::now();
    while FOLDERS.load(Ordering::Relaxed) > 0 && begun.elapsed() < most {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The part before `\begin{document}`; `None` if that isn't in this file.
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

fn is_private(name: &str) -> bool {
    name.starts_with(OURS) || name.starts_with(BEFORE.1)
}

/// A product of the build, or something that only concerns one run. Everything else is read by the next pass.
fn is_product(name: &str) -> bool {
    is_private(name)
        || [".pdf", ".log", ".synctex.gz", ".synctex", ".synctex(busy)", ".fls", ".fdb_latexmk", ".blg", ".ilg", ".xdv"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// The files in the output folder that the next pass reads, with relative paths.
pub(crate) fn carried(job: &Job) -> io::Result<HashMap<PathBuf, Vec<u8>>> {
    if job.is_beside() { beside(job) } else { carried_in(&job.folder()) }
}

/// The user's own files are there too, so only take what belongs to this document: what is named like it, what the last
/// full build says it wrote, and what `minted` keeps.
fn beside(job: &Job) -> io::Result<HashMap<PathBuf, Vec<u8>>> {
    /// Not written by TeX, or not read again.
    const SOURCES: &[&str] = &[
        "bbx", "bib", "bst", "cbx", "cfg", "cls", "def", "eps", "jpeg", "jpg", "lbx", "ltx", "lua", "md", "png", "qmd",
        "rmd", "rnw", "sty", "svg", "tex", "txt",
    ];
    let dir = job.folder();
    let stem = job.main.file_stem().unwrap_or_default().to_string_lossy();
    let is_ours = |name: &str| {
        let end = name.strip_prefix(&*stem).and_then(|rest| rest.strip_prefix('.'));
        end.is_some_and(|end| !SOURCES.contains(&end.to_ascii_lowercase().as_str())) && !is_product(name)
    };
    let record = fs::read(dir.join(format!("{stem}.fls"))).unwrap_or_default();
    let record = String::from_utf8_lossy(&record);
    let wrote = record.lines().filter_map(|line| line.strip_prefix("OUTPUT "));
    let wrote = wrote.map(|name| PathBuf::from(name.trim_start_matches("./")));
    let mut names: HashSet<PathBuf> = wrote
        .filter(|name| name.components().all(|part| matches!(part, Component::Normal(_))))
        .filter(|name| !is_product(&name.to_string_lossy()))
        .collect();
    let list = |folder: &Path| -> io::Result<Vec<(String, bool)>> {
        let named =
            |entry: fs::DirEntry| Some((entry.file_name().into_string().ok()?, entry.file_type().ok()?.is_dir()));
        Ok(fs::read_dir(folder)?.flatten().filter_map(named).collect())
    };
    for (name, is_folder) in list(&dir)? {
        if !is_folder && is_ours(&name) {
            names.insert(name.into());
        } else if is_folder && name.starts_with("_minted") {
            let kept = list(&dir.join(&name))?.into_iter().map(|(file, _)| Path::new(&name).join(file));
            names.extend(kept.filter(|file| is_cache(file)));
        }
    }
    let mut found = HashMap::new();
    for name in names {
        match patient(|| fs::read(dir.join(&name))) {
            Ok(bytes) => drop(found.insert(name, bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(found)
}

/// The same when everything in `dir` was made by a build.
fn carried_in(dir: &Path) -> io::Result<HashMap<PathBuf, Vec<u8>>> {
    let (mut found, mut next) = (HashMap::new(), vec![PathBuf::new()]);
    while let Some(folder) = next.pop() {
        for entry in fs::read_dir(dir.join(&folder))? {
            let entry = entry?;
            let path = folder.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let old = folder == Path::new(BEFORE.0) && outside::is_engine(&name);
                if name != PRIVATE && !is_private(&name) && !old {
                    next.push(path);
                }
            } else if !is_product(&entry.file_name().to_string_lossy()) {
                found.insert(path, patient(|| fs::read(entry.path()))?);
            }
        }
    }
    Ok(found)
}

/// Written but never read: `biblatex` telling other programs what to do. The package only checks whether the file
/// exists.
fn is_note(name: &Path) -> bool {
    name.to_string_lossy().ends_with(".run.xml")
}

/// What `minted` keeps about the code it has coloured. It sees to that itself: what is missing is made again.
fn is_cache(name: &Path) -> bool {
    name.extension().is_some_and(|x| x == "minted")
}

/// Which pieces of code the kept files belong to; rewritten when the code changes.
fn is_index(name: &Path) -> bool {
    name.to_string_lossy().ends_with(".index.minted")
}

/// For each place inside the project, looks first at the same place in `folder`, where the unsaved files are.
fn with_copies(places: &str, folder: &str) -> String {
    let mut all = vec![];
    for place in places.split(SEPARATOR) {
        let name = place.strip_prefix("./").unwrap_or(place);
        let inside = name.starts_with(|c: char| c.is_alphanumeric() || c == '_')
            && !name.contains("..")
            && !name.contains(':')
            && !name.contains('$');
        if inside {
            all.push(format!("{folder}/{name}"));
        }
        all.push(place.to_owned());
    }
    all.join(&SEPARATOR.to_string())
}

/// On Windows, antivirus software and cloud drives open a file to look at it just after another program has written it,
/// and then it can't be replaced or deleted. Waiting a moment is enough; it isn't worth typesetting from scratch.
pub(crate) fn patient<R>(mut act: impl FnMut() -> io::Result<R>) -> io::Result<R> {
    let begun = Instant::now();
    loop {
        let result = act();
        // 32 and 33: another program is using it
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
    // If there is a folder of the same name, the one without .tex can't be placed; after typesetting we check whether
    // it was read
    places(name).filter(|place| !dir.join(place).is_dir()).try_for_each(|place| put(dir, &place, text.as_bytes()))
}

/// Comes with TeX. There are hundreds and they almost never change; if one does, [`stale`] notices after typesetting.
fn is_installed(path: &Path) -> bool {
    path.components().any(|part| {
        let part = part.as_os_str().to_string_lossy();
        ["texmf-dist", "texmf-var", "texmf-config", "miktex"].iter().any(|name| part.eq_ignore_ascii_case(name))
    })
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// Cleans up what was left behind when the program ended abruptly.
pub(crate) fn sweep(job: &Job) {
    outside::sweep(&job.private(), OLD);
    // Earlier versions left these among the results
    let _ = fs::remove_dir_all(job.folder().join("overglyph-picture"));
    let before = job.folder().join(BEFORE.0);
    outside::sweep(&before, OLD);
    // Only if it is empty
    let _ = fs::remove_dir(before);
}

fn next(folder: &str, name: &Path) -> String {
    NEXT.replace("@TAIL@", &format!("\"{folder}/{TAILS}/{}\"", slashes(name)))
}

/// The files in `folder` whose kind in the record is `kind`.
fn used(record: &str, kind: &str, folder: &str) -> HashSet<PathBuf> {
    let names = record.lines().filter_map(|line| line.strip_prefix(kind));
    let inside = names.filter_map(|name| {
        let name = name.replace('\\', "/");
        name.split_once(&format!("{folder}/")).map(|(_, rest)| PathBuf::from(rest))
    });
    inside.collect()
}

/// Files the record says were read directly, not counting those in `folder`.
fn direct(record: &str, dir: &Path, folder: &str) -> HashSet<PathBuf> {
    let names = record.lines().filter_map(|line| line.strip_prefix("INPUT "));
    let outside = names.filter(|name| !name.replace('\\', "/").contains(&format!("{folder}/")));
    outside.map(|name| plain(&dir.join(name))).collect()
}

/// Where copies go. For `\input{two}` only `two` is looked for in the output folder, without adding `.tex`.
fn places(name: &Path) -> impl Iterator<Item = PathBuf> {
    let short = name.extension().is_some_and(|x| x == "tex").then(|| name.with_extension(""));
    [name.to_owned()].into_iter().chain(short)
}

fn slashes(name: &Path) -> String {
    name.to_string_lossy().replace('\\', "/")
}

impl Standby {
    /// Starts an engine and returns once it has stopped. Call after a successful build. `deep` is where to stop;
    /// without it, at the start of the body. Returns `None` for documents this doesn't suit.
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
        // Quotes and % can't be written in a file name; with subfiles the preamble is in another main file
        let odd = |name: &str| name.contains(['"', '%', '{', '}', '#', '~']) || name.contains("..");
        if odd(name) || preamble.windows(10).any(|w| w == b"{subfiles}") {
            return Ok(None);
        }
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = job.inside(&format!("{PRIVATE}/{}-{number}", std::process::id()));
        crate::claim::make(&job.private());
        let own = Folder::new(dir.join(&folder));
        fs::create_dir_all(&own.0).map_err(Failure::Io)?;
        for (name, bytes) in &given {
            put(&own.0, name, bytes).map_err(Failure::Io)?;
        }
        let defer = SLIDES.to_owned() + &DEFER.replace("@LATER@", &format!("{folder}/{LATER}"));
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
                // The engine looks in the output folder first, so \include{ch/one} reads our copy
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
        // For unsaved files, the engine finds our copies in its own folder first
        let mut copied = vec![];
        for (name, text) in seen.texts.unsaved.iter().filter(|(name, _)| !inside(name)) {
            copy(&own.0, name, text).map_err(Failure::Io)?;
            copied.push(name.clone());
        }

        let start = Start::of(job);
        let mut command = job.command(engine.program());
        command.args(start.shell.then_some("-shell-escape"));
        command
            .args(["-recorder", "-synctex=1", "-interaction=nonstopmode", "-file-line-error"])
            .args([format!("-jobname={stem}"), format!("-output-directory={folder}"), format!("{folder}/{COPY}")])
            .current_dir(dir)
            .envs(&start.env)
            // Newer engines set this themselves, for the programs they start
            .env("TEXMF_OUTPUT_DIRECTORY", &folder)
            .env("max_print_line", "2000");
        if let Some(places) = start.var("TEXINPUTS").and_then(|places| places.into_string().ok()) {
            command.env("TEXINPUTS", with_copies(&places, &folder));
            // The engine only looks once at which folders there are
            let record = fs::read(job.folder().join(format!("{stem}.fls"))).unwrap_or_default();
            let read = direct(&String::from_utf8_lossy(&record), dir, if job.is_beside() { PRIVATE } else { &job.out });
            for folder in read.iter().filter_map(|path| path.strip_prefix(dir).ok()?.parent()) {
                let _ = fs::create_dir_all(own.0.join(folder));
            }
        }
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
        // If it changed again during preparation, we don't know which version was read
        let time = |path: &PathBuf| modified(path).filter(|time| *time <= started);
        let times = inputs.iter().filter(|path| !is_installed(path)).map(|path| (path.clone(), time(path))).collect();
        let later = used.contains(Path::new(LATER));
        let state = State::read(stem, &given);
        Ok(Some(Self {
            held,
            job,
            start,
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

    /// Stopped at the start of the body, not in the middle.
    pub fn at_start(&self) -> bool {
        self.deep.is_none()
    }

    /// Whether it can still be used to build this document, `now` being the current state; if so, returns what to tell
    /// it.
    pub fn fits(&self, job: &Job, now: &Now) -> Option<Plan> {
        let dir = job.main.parent()?;
        let same = self.job == *job
            && self.start == Start::of(job)
            && self.since.elapsed() < OLD
            && preamble(&now.texts.bytes(Path::new(job.main.file_name()?))?) == Some(&self.preamble);
        if !same {
            note("the waiting engine does not fit: the preamble or the job changed");
            return None;
        }
        let read = |name: &Path| now.texts.text(name);
        // Something read earlier has changed again, saved or not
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
        // The table of contents or similar changed too: if not read yet, replace it with the new one
        let is_aux = |name: &Path| name.extension().is_some_and(|x| x == "aux");
        if self.given.keys().any(|name| !is_aux(name) && !is_cache(name) && !now.files.contains_key(name)) {
            return None;
        }
        let mut files = now.files.clone();
        let bookmarks = bookmarks(job);
        let deferred = |name: &Path| self.later && name == bookmarks;
        let toc = PathBuf::from(job.main.with_extension("toc").file_name()?);
        for (name, guess) in [(toc, &now.guess.contents), (bookmarks.clone(), &now.guess.bookmarks)] {
            // It is only an estimate; if it can't be replaced, never mind: if it is wrong, there will be another pass
            if let Some(guess) = guess.clone().filter(|_| !self.used.contains(&name) || deferred(&name)) {
                files.insert(name, guess);
            }
        }
        // Deferred bookmarks always have to be written out
        files.retain(|name, bytes| {
            if is_cache(name) {
                // Saves colouring what an earlier pass has coloured
                return !is_index(name) && !self.given.contains_key(name) && !self.used.contains(name);
            }
            !is_aux(name) && !is_note(name) && (deferred(name) || self.given.get(name) != Some(bytes))
        });
        if files.keys().any(|name| self.used.contains(name) && !deferred(name)) {
            return None;
        }
        let opened = files.extract_if(|name, _| self.opened.contains(name) && !deferred(name)).collect();
        // The earlier part has been typeset with the old numbers. Labels may be pieced together, so only look at the
        // last segment
        let used = |deep: &Deep, key: &String| {
            let key = key.strip_suffix("@cref").unwrap_or(key);
            let part = key.rsplit([':', '-', '_', '.', '/', ' ']).next().unwrap_or(key);
            deep.heads.iter().chain(deep.finished.iter().map(|(_, text)| text)).any(|text| text.contains(part))
        };
        let wrong = |deep: &Deep| changes.keys.iter().any(|key| used(deep, key));
        (!self.deep.as_ref().is_some_and(wrong)).then_some(Plan { expected, changes, opened, files })
    }

    /// Typesets the rest; `plan` comes from [`fits`](Self::fits). `allow`: if there are errors, decides whether they
    /// are acceptable.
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
        let out = job.folder();
        let stem = job.main.with_extension("");
        let stem = stem.file_name().unwrap_or_default().to_string_lossy();
        let numbers = plan.changes.code + if later { "\\OGl %\n" } else { "" };
        fs::write(own.join(NUMBERS), numbers).map_err(Failure::Io)?;
        let bookmarks = bookmarks(&job);
        // For the file it stopped in, the part already read was compared in `fits`
        let main = PathBuf::from(job.main.file_name().unwrap_or_default());
        let chain = deep.as_ref().map_or_else(|| vec![(main, 0)], |deep| deep.stop.chain.clone());
        let seen: Vec<_> = chain.iter().map(|(name, _)| dir.join(name)).collect();
        let mut reached = job.main.clone();
        for (name, lines) in &chain {
            let Some(bytes) = now.texts.bytes(name) else { return Ok(Finished::Doubtful) };
            // One % per line keeps the line numbers the same as the original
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
            // Our copy wasn't read; the saved version was typeset
            return Ok(Finished::Doubtful);
        }

        // Change the copies' names back to the original ones
        let main = job.main.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = slashes(own.strip_prefix(dir).unwrap_or(own));
        let mut names = vec![(format!("{folder}/{COPY}"), main)];
        names.extend(chain.iter().map(|(name, _)| (format!("{folder}/{TAILS}/{}", slashes(name)), slashes(name))));
        // Longer names first, so `two` doesn't replace half of `two.tex`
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

        let mut after = carried_in(own).map_err(Failure::Io)?;
        after.retain(|name, _| !copies.contains(name));
        let changed: Vec<_> = after.iter().filter(|(name, bytes)| now.files.get(*name) != Some(bytes)).collect();
        // latexmk doesn't know about this pass and would think the earlier results are still current; without the
        // record it checks from scratch
        match patient(|| fs::remove_file(out.join(format!("{stem}.fdb_latexmk")))) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(Failure::Io(e)),
            _ => {}
        }
        for (name, bytes) in &changed {
            put(&out, name, bytes).map_err(Failure::Io)?;
        }
        for name in now.files.keys().filter(|name| is_cache(name) && !after.contains_key(*name)) {
            let _ = fs::remove_file(out.join(name));
        }
        for end in ["synctex.gz", "log", "pdf"] {
            patient(|| fs::rename(made(end), out.join(format!("{stem}.{end}")))).map_err(Failure::Io)?;
        }
        let place = |end: &str| Some(out.join(format!("{stem}.{end}")));
        // For .aux files the meaning counts: citing the same entry once more, or numbers that match what we worked out,
        // need no new build
        let is_aux = |name: &Path| name.extension().is_some_and(|x| x == "aux");
        let moved = after.iter().filter(|(name, bytes)| {
            !is_aux(name) && !is_note(name) && !is_cache(name) && given.get(*name) != Some(bytes)
        });
        let moved: Vec<_> = moved.map(|(name, _)| name).collect();
        let state = State::read(&stem, &after);
        let before = State::read(&stem, &now.files);
        let used = used(&String::from_utf8_lossy(&inputs), "INPUT ", &folder);
        // Which program's input it is
        let tool = |name: &Path| match name.extension()?.to_str()? {
            _ if name.file_stem() != job.main.file_stem() => None,
            "idx" => Some(Tool::Makeindex),
            "bcf" => Some(Tool::Biber),
            _ => None,
        };
        let known = |name: &Path| tool(name).filter(|tool| others.has(*tool)).is_some();
        // Only changed since the last results, so that program hasn't read it yet
        let mut tools: Vec<_> = changed.iter().filter_map(|(name, _)| tool(name)).collect();
        if before.needs_bibtex(&state) {
            tools.push(Tool::Bibtex);
        }
        // Files the engine doesn't read itself are for other programs; so are .aux files not mentioned in the main
        // file's .aux
        let odd = moved.iter().any(|name| !known(name) && !used.contains(*name) && !(later && **name == bookmarks))
            || changed.iter().any(|(name, _)| is_aux(name) && !state.has_read(name))
            || before.other_bibtex(&state)
            || tools.iter().any(|tool| !others.has(*tool));
        let settled = !odd && plan.expected.same_text(&state) && moved.iter().all(|name| known(name));
        if settled {
            // The bookmarks were replaced, but it still compares with the old ones
            problems.retain(|problem| !problem.message.contains("has changed") || !problem.message.contains(".out"));
        }
        let last = settled && tools.is_empty();
        let output = Output { ok, last, pdf: place("pdf"), log: place("log"), problems, why: None };
        Ok(Finished::Made(Made { output, settled, tools: (!odd).then_some(tools), inputs: read, begun }))
    }
}

/// The name of `hyperref`'s bookmarks file.
fn bookmarks(job: &Job) -> PathBuf {
    job.main.with_extension("out").file_name().map(PathBuf::from).unwrap_or_default()
}

/// Changes the copies' names in SyncTeX back to the original ones, and merges files that were split in two.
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
        // A record is one character, then the file number and the line number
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

/// A file read before the stop was modified after the engine started, not counting `seen`. `next` is the first one read
/// after the stop.
fn stale(record: &str, dir: &Path, next: &Path, seen: &[PathBuf], started: SystemTime) -> bool {
    let next = plain(next);
    let own = dir.join("");
    let inputs = record.lines().filter_map(|line| line.strip_prefix("INPUT ")).map(|name| plain(&dir.join(name)));
    let mut reached = false;
    let early = inputs.take_while(|path| {
        reached = *path == next;
        !reached
    });
    // Files we wrote ourselves (the copy of the preamble, .aux) are new, of course
    let changed = early
        .filter(|path| !path.strip_prefix(&own).is_ok_and(|rest| rest.components().any(|c| c.as_os_str() == PRIVATE)))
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
    fn looks_for_unsaved_files_first() {
        let list = |places: &[&str]| places.join(&super::SEPARATOR.to_string());
        let places = list(&["./sty//", "../up", "/abs", "", "in"]);
        let all = list(&["o/1/sty//", "./sty//", "../up", "/abs", "", "o/1/in", "in"]);
        assert_eq!(super::with_copies(&places, "o/1"), all);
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
