//! Makes Quarto use our standby engine, without changing Quarto.
//!
//! To make a PDF, Quarto starts a program such as `lualatex` by name in the document's folder. We put a stand-in with
//! the same name at the front of `PATH`. It is really Overglyph itself: it tells the running Overglyph which `.tex` to
//! typeset, [`Session`] builds it, and the PDF and log are put back where Quarto expects them. All of Quarto's other
//! steps stay as they are.
//!
//! Whenever anything is uncertain, the stand-in runs the real engine instead, and Quarto never notices a difference.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};
use std::{env, fs, thread};

use host::process::{self, Cancel};
use host::tools;
use overglyph_tex::quicktex::{Engine, Job, Keep, Mode, Session, Why};

use crate::cells::Record;
use crate::{Pending, Tool, jupyter};

/// How the stand-in finds us, and the real engine.
pub const ADDRESS: &str = "OVERGLYPH_TEX";
const REAL_PATH: &str = "OVERGLYPH_TEX_PATH";

/// Set for a Quarto that only wants to know whether `tlmgr --version` succeeds. Quarto 1 asks three times for each PDF, and
/// on Windows each time takes about a second.
pub(crate) const TLMGR: &str = "OVERGLYPH_TLMGR";

const ENGINES: [(&str, Engine); 3] =
    [("lualatex", Engine::LuaLatex), ("xelatex", Engine::XeLatex), ("pdflatex", Engine::PdfLatex)];

/// Our answers: it is typeset; or don't typeset, this render is no longer needed. Anything else means use the real
/// engine.
const DONE: &str = "done";
const STOP: &str = "stop";

/// q2 only looks for engines next to `tlmgr`, so these need stand-ins too. We don't interfere and pass everything on to
/// the real program.
const COMPANIONS: [&str; 11] = [
    "tlmgr",
    "kpsewhich",
    "biber",
    "bibtex",
    "bibtex8",
    "makeindex",
    "fmtutil",
    "fmtutil-sys",
    "updmap",
    "updmap-sys",
    "mktexlsr",
];

/// These options don't affect the result, or we would add them anyway. With any others, the real engine takes over.
const HARMLESS: [&str; 5] =
    ["-halt-on-error", "-file-line-error", "-synctex=1", "-interaction=batchmode", "-interaction=nonstopmode"];

/// The running program called [`stand_in`] at startup. Other programs (tests, for example) can't act as a stand-in.
static READY: OnceLock<()> = OnceLock::new();

/// Whether the program was started as a stand-in. If so, does the work and returns the exit code. Must be called first
/// thing in the program.
pub fn stand_in() -> Option<i32> {
    let mut args = env::args_os();
    let name = args.next().map(PathBuf::from)?;
    let name = name.file_stem()?.to_str()?.to_lowercase();
    if name == jupyter::NAME {
        return Some(jupyter::stand_in(&args.collect::<Vec<_>>()));
    }
    let engine = ENGINES.iter().any(|(engine, _)| *engine == name);
    if !engine && !COMPANIONS.contains(&name.as_str()) {
        let _ = READY.set(());
        return None;
    }
    // Not told whom to ask, and must not open a window either
    let (Some(address), Some(path)) = (env::var(ADDRESS).ok(), env::var_os(REAL_PATH)) else { return Some(1) };
    let args: Vec<OsString> = args.collect();
    if name == "tlmgr" && args == ["--version"] && env::var_os(TLMGR).is_some() {
        // It has no stand-in unless it is installed
        println!("tlmgr");
        return Some(0);
    }
    match if engine { ask(&address, &name, &args) } else { None }.as_deref() {
        Some(DONE) => return Some(0),
        Some(STOP) => return Some(1),
        _ => {}
    }
    let Some(real) = find(&name, &path) else { return Some(1) };
    let mut real = Command::new(real);
    process::hide(&mut real);
    let real = real.args(&args).env("PATH", path).env_remove(ADDRESS).env_remove(REAL_PATH);
    Some(real.status().ok().and_then(|status| status.code()).unwrap_or(1))
}

/// Where the real program is. On Windows `tlmgr` is a `.bat`.
pub fn find(name: &str, path: &OsStr) -> Option<PathBuf> {
    let ends: &[&str] = if cfg!(windows) { &[".exe", ".bat", ".cmd"] } else { &[""] };
    let folders: Vec<_> = env::split_paths(path).collect();
    let files = folders.iter().flat_map(|folder| ends.iter().map(move |end| folder.join(format!("{name}{end}"))));
    files.into_iter().find(|file| file.is_file())
}

/// On Windows `tlmgr` is a `.bat`, and Quarto only recognizes that name. If `real` is one, puts a script of that name next
/// to the stand-in.
pub fn put_script(real: &Path, folder: &Path, name: &str) -> io::Result<()> {
    if let Some(end) = real.extension().filter(|end| cfg!(windows) && *end != "exe") {
        let script = folder.join(name).with_extension(end);
        if !script.exists() {
            fs::write(script, format!("@\"%~dp0{name}.exe\" %*\r\n"))?;
        }
    }
    Ok(())
}

/// The `PATH` that `command` will get.
pub(crate) fn path_of(command: &Command) -> OsString {
    let set = command.get_envs().find(|(name, _)| name.eq_ignore_ascii_case("PATH"));
    let path = set.and_then(|(_, path)| path).map(OsString::from).or_else(tools::path);
    path.or_else(|| env::var_os("PATH")).unwrap_or_default()
}

/// The folder in `cache` for stand-ins of this kind. After a program update they must be replaced too, so it gets a new
/// one.
pub fn folder(program: &Path, cache: &Path, kind: &str) -> io::Result<PathBuf> {
    let made = fs::metadata(program)?.modified()?.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let folder = cache.join(format!("{kind}-{}", made.as_millis()));
    if folder.is_dir() {
        return Ok(folder);
    }
    fs::create_dir_all(&folder)?;
    for old in fs::read_dir(cache)?.flatten().map(|entry| entry.path()) {
        let ours = old.file_name().is_some_and(|name| name.to_string_lossy().starts_with(&format!("{kind}-")));
        if ours && old != folder {
            // Ones in use can't be deleted; leave them for next time
            let _ = fs::remove_dir_all(old);
        }
    }
    Ok(folder)
}

/// Puts a stand-in called `name` there, unless it is there already.
pub fn put(program: &Path, folder: &Path, name: &str) -> io::Result<()> {
    let to = folder.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    if to.exists() {
        return Ok(());
    }
    // Another window may be putting it there at the same time
    link(program, &to).or_else(|e| if to.exists() { Ok(()) } else { Err(e) })
}

/// Asks Overglyph to typeset. If it exits, the connection drops too.
fn ask(address: &str, name: &str, args: &[OsString]) -> Option<String> {
    let (port, key) = address.split_once(' ')?;
    let folder = env::current_dir().ok()?;
    let mut words = vec![key, name, folder.to_str()?];
    for arg in args {
        words.push(arg.to_str()?);
    }
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port.parse().ok()?)).ok()?;
    stream.write_all(words.join("\0").as_bytes()).ok()?;
    stream.shutdown(Shutdown::Write).ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    Some(answer)
}

/// The names of the engines that can be replaced.
pub fn names() -> impl Iterator<Item = &'static str> {
    ENGINES.iter().map(|(name, _)| *name)
}

/// What the stand-in asks for.
struct Request {
    engine: Engine,
    main: PathBuf,
}

impl Request {
    /// Declines if there are options we don't understand.
    fn read(text: &str, key: &str) -> Option<Self> {
        Self::find(text, key, |option| HARMLESS.contains(&option))
    }

    fn find(text: &str, key: &str, knows: impl Fn(&str) -> bool) -> Option<Self> {
        let mut words = text.split('\0');
        if words.next()? != key {
            return None;
        }
        let (name, folder) = (words.next()?, Path::new(words.next()?));
        Self::of(name, folder, words, knows)
    }

    fn of<'a>(
        name: &str,
        folder: &Path,
        words: impl Iterator<Item = &'a str>,
        knows: impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let engine = ENGINES.iter().find(|(engine, _)| *engine == name)?.1;
        let (options, files): (Vec<_>, Vec<_>) = words.partition(|word| word.starts_with('-'));
        let [file] = files[..] else { return None };
        let plain = Path::new(file).file_name().is_some_and(|name| name == Path::new(file)) && file.ends_with(".tex");
        (plain && options.iter().all(|option| knows(option))).then(|| Self { engine, main: folder.join(file) })
    }
}

/// The `.tex` we saw, and the engine Quarto wanted to use.
pub(crate) type Capture = Option<(Engine, Vec<u8>)>;

/// Typesets the `.tex` files Quarto generates. Keep using the same one for a document, so that engines can be prepared
/// ahead of time.
pub struct Typesetter {
    /// The program that has [`stand_in`].
    program: PathBuf,
    /// Its stand-ins are here.
    folder: PathBuf,
    pub(crate) session: Option<Session>,
    /// The `.tex` typeset last time. Quarto runs several passes in a row; if the content is unchanged there is no need
    /// to typeset again.
    pub(crate) last: Option<(PathBuf, Vec<u8>)>,
    /// No code was run this time; an earlier record was used.
    pub(crate) record: Option<Record>,
    /// Only the `.tex` Quarto generates is wanted, no typesetting.
    pub(crate) capture: Option<Capture>,
    /// Where Quarto puts the `.tex` while capturing, and when that had been written as we stopped it. If it changes after
    /// that, it belongs to a Quarto that the user started.
    pub(crate) written_at: (PathBuf, Option<SystemTime>),
    /// Whether swapping the text is reliable for this document (file, format, settings).
    pub(crate) proven: Option<((PathBuf, String, String, crate::Tool), bool)>,
    /// The `.tex` of the document being rendered, spelled the way the user opened it.
    pub(crate) tex: PathBuf,
    /// Which generation the last render used.
    pub(crate) tool: Option<Tool>,
    /// The last unsaved typesetting: the editor's text, and the resulting `.tex`.
    pub(crate) written: Option<(String, Vec<u8>)>,
    /// The record can't be used, so this render doesn't count.
    pub(crate) broken: bool,
    /// Code was just run and hasn't been recorded yet.
    pub(crate) pending: Option<Pending>,
    /// Missing packages that Quarto has already been asked to install.
    pub(crate) missing: Option<String>,
    /// Always do a full build.
    pub full: bool,
    /// Why it was a full build; `None` if the most recent one used the standby engine.
    pub why: Option<Why>,
    /// Which engines stand by.
    pub(crate) keep: Keep,
    /// Only if Quarto was started by others.
    pub(crate) outside: Option<Outside>,
}

/// What a typesetter knows that only does what stand-ins of others ask for.
#[derive(Default)]
pub(crate) struct Outside {
    /// The `PATH` Quarto had.
    pub(crate) path: OsString,
    /// When the `.tex` was written that was typeset last by [`Typesetter::take`].
    taken: Option<SystemTime>,
    /// The document as it was then, and that `.tex`.
    pub(crate) real: Option<(String, Vec<u8>)>,
    /// The format, once we have found out which one gives that `.tex`.
    pub(crate) to: Option<String>,
}

/// What [`Typesetter::take`] has done.
#[derive(Debug)]
pub struct Taken {
    /// The `.tex`, still next to the document; Quarto may delete it once it goes on.
    pub tex: PathBuf,
    /// Our own copy of the PDF, with the SyncTeX next to it.
    pub pdf: PathBuf,
    /// Quarto only ran the engine once more for the same render.
    pub again: bool,
}

impl Typesetter {
    /// Uses the running program as the stand-in; `None` if that isn't possible, and Quarto typesets as usual.
    pub fn of_this_program(cache: &Path) -> Option<Self> {
        READY.get()?;
        Self::new(&env::current_exe().ok()?, cache).ok()
    }

    /// `program` is a program that calls [`stand_in`] at startup; its stand-ins go in `cache`.
    pub fn new(program: &Path, cache: &Path) -> io::Result<Self> {
        let folder = folder(program, cache, "engines")?;
        Ok(Self { program: program.to_owned(), folder, outside: None, ..Self::outside(OsString::new()) })
    }

    /// For programs with their own way of hearing from stand-ins, see [`take`](Self::take). `path` is the `PATH` to
    /// find TeX and Quarto with.
    pub fn outside(path: OsString) -> Self {
        Self {
            program: PathBuf::new(),
            folder: PathBuf::new(),
            session: None,
            last: None,
            record: None,
            capture: None,
            written_at: Default::default(),
            proven: None,
            tex: PathBuf::new(),
            tool: None,
            written: None,
            broken: false,
            pending: None,
            missing: None,
            full: false,
            why: None,
            keep: Keep::default(),
            outside: Some(Outside { path, ..Outside::default() }),
        }
    }

    /// Lets one that is [`outside`](Self::outside) start Quarto itself for [`live_outside`](Self::live_outside).
    /// `program` and `cache` are as for [`new`](Self::new).
    pub fn with_program(&mut self, program: &Path, cache: &Path) -> io::Result<()> {
        self.folder = folder(program, cache, "typing")?;
        self.program = program.to_owned();
        Ok(())
    }

    /// Does what Quarto wanted this engine to do in this folder. `None` if it can't be done properly and the real
    /// engine has to do it. `document` is what Quarto was rendering, if known.
    pub fn take(
        &mut self,
        name: &str,
        folder: &Path,
        args: &[String],
        document: Option<&Path>,
        cancel: &Cancel,
    ) -> Option<Taken> {
        let words = args.iter().map(String::as_str);
        let request = Request::of(name, folder, words, |option| HARMLESS.contains(&option))?;
        let main = request.main.clone();
        if let Some(document) = document {
            self.tex = document.with_file_name(main.file_name()?);
        }
        let written = || fs::metadata(&main).and_then(|about| about.modified()).ok();
        if written() != self.outside.as_ref()?.taken {
            // Another render: even with the same text, a picture may be different
            self.last = None;
        }
        let again = self.last.is_some();
        let text = document.and_then(|document| fs::read_to_string(document).ok());
        self.typeset(request, cancel)?;
        if let Some(text) = &text {
            self.compare(text);
        }
        let (tex, real) = self.last.clone()?;
        let outside = self.outside.as_mut()?;
        (outside.taken, outside.real) = (written(), text.map(|text| (text, real)));
        let pdf = self.session.as_ref()?.job().folder().join(main.file_name()?).with_extension("pdf");
        Some(Taken { tex, pdf, again })
    }

    /// Chooses which engines stand by. Those no longer wanted end at once.
    pub fn keep(&mut self, keep: Keep) {
        self.keep = keep;
        self.session.iter_mut().for_each(|session| session.keep(keep));
    }

    /// Waits until everything prepared ahead of time is ready. For tests and benchmarks.
    pub fn settle(&self) {
        self.session.iter().for_each(Session::settle);
    }

    /// How to typeset this one, with the TeX that was chosen.
    pub(crate) fn job(&self, tex: &Path, engine: Engine) -> Option<Job> {
        let job = job(tex, Some(engine))?;
        Some(match &self.outside {
            Some(outside) => job.with_path(Some(outside.path.clone())),
            None => job,
        })
    }

    /// Typesets this one and puts the results next to the `.tex`. `None` if it can't be done properly, and the real
    /// engine takes over.
    fn typeset(&mut self, request: Request, cancel: &Cancel) -> Option<()> {
        let Request { engine, main } = request;
        // The stand-in reports the real location, which may have gone through a link or a Windows short name; one
        // document must have only one spelling
        let main = if same_place(&main, &self.tex) { self.tex.clone() } else { main };
        let job = self.job(&main, engine)?;
        let made = fs::read(&main).ok()?;
        let mut text = steady(made.clone());
        if text != made {
            fs::write(&main, &text).ok()?;
        }
        // Without our own stand-ins nobody else looks for the SyncTeX there, and Quarto wouldn't remove it
        let ends: &[_] = if self.outside.is_some() { &["pdf", "log"] } else { &["pdf", "log", "synctex.gz"] };
        let put = || {
            for &end in ends {
                let made = job.folder().join(main.file_name()?).with_extension(end);
                if let Err(e) = place(&made, &main.with_extension(end))
                    && (end != "synctex.gz" || e.kind() != io::ErrorKind::NotFound)
                {
                    return None;
                }
            }
            Some(())
        };
        if self.last.as_ref().is_some_and(|(last, same)| *last == main && *same == text) {
            return put();
        }
        self.last = None;
        if let Some(record) = &self.record {
            let whole = std::str::from_utf8(&text).ok().and_then(|tex| record.complete(tex));
            self.broken = whole.is_none();
            text = whole?.into_bytes();
            fs::write(&main, &text).ok()?;
        }
        fs::create_dir_all(job.folder()).ok()?;
        let session = self.session.take().filter(|session| *session.job() == job);
        let mut session = session.unwrap_or_else(|| Session::resume(job.clone()));
        session.keep(self.keep);
        let mut made = None;
        let mode = if self.full { Mode::Full } else { Mode::Quick };
        let built = session.build(mode, true, cancel, &mut |output| made = Some(output));
        self.session = Some(session);
        built.ok()?;
        let output = made.filter(|output| output.ok && output.last && output.pdf.is_some())?;
        put()?;
        self.why = output.why;
        self.last = Some((main, text));
        Some(())
    }

    /// Makes programs started by `command` use the stand-ins, and runs `work` until it ends. If the stand-ins can't be
    /// set up, runs as usual.
    pub(crate) fn serve<T: Send>(
        &mut self,
        mut command: Command,
        cancel: &Cancel,
        work: impl FnOnce(Command, &Cancel) -> T + Send,
    ) -> T {
        self.last = None;
        self.why = None;
        self.broken = false;
        let key = key();
        let Ok(listener) = self.listen(&mut command, &key) else { return work(command, cancel) };
        let (capturing, inner) = (self.capture.is_some(), Cancel::default());
        thread::scope(|scope| {
            let work = scope.spawn(|| work(command, &inner));
            let mut waiting = None;
            while !work.is_finished() {
                // Once we have the `.tex`, nothing else is wanted from Quarto
                if !inner.cancelled() && (cancel.cancelled() || capturing && matches!(self.capture, Some(Some(_)))) {
                    self.written_at.1 = fs::metadata(&self.written_at.0).and_then(|about| about.modified()).ok();
                    inner.cancel();
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        // If we can't make sense of each other, hang up; the stand-in will manage on its own
                        waiting = self.answer(stream, &key, cancel).ok().flatten().or(waiting);
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
            let done = work.join();
            // It has been stopped as well, but if not, it must not run the real engine now
            let _ = waiting.map(|mut stream| stream.write_all(STOP.as_bytes()));
            done.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }

    /// Only programs that are installed get a stand-in.
    fn arrange(&self, path: &OsStr) -> io::Result<()> {
        for name in ENGINES.iter().map(|(name, _)| *name).chain(COMPANIONS) {
            let to = self.folder.join(format!("{name}{}", env::consts::EXE_SUFFIX));
            let real = find(name, path);
            if let Some(real) = &real {
                put_script(real, &self.folder, name)?;
            }
            match (real.is_some(), to.exists()) {
                (true, false) => put(&self.program, &self.folder, name)?,
                (false, true) => fs::remove_file(&to)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Waits for stand-ins to ask, and tells `command` where they are.
    fn listen(&self, command: &mut Command, key: &str) -> io::Result<TcpListener> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let path = path_of(command);
        self.arrange(&path)?;
        let all = env::join_paths([self.folder.clone()].into_iter().chain(env::split_paths(&path)));
        let (all, port) = (all.map_err(io::Error::other)?, listener.local_addr()?.port());
        command.env("PATH", all).env(REAL_PATH, path).env(ADDRESS, format!("{port} {key}"));
        Ok(listener)
    }

    /// Returns the connection if the stand-in has to stay as it is. Otherwise Quarto would go on and look into why
    /// typesetting failed, with programs that might outlive it and take many seconds.
    fn answer(&mut self, mut stream: TcpStream, key: &str, cancel: &Cancel) -> io::Result<Option<TcpStream>> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut text = String::new();
        (&mut stream).take(1 << 20).read_to_string(&mut text)?;
        if let Some(capture) = &mut self.capture {
            if let Some(request) = Request::find(&text, key, |_| true) {
                *capture = fs::read(&request.main).ok().map(|tex| (request.engine, steady(tex)));
                // Don't typeset; this render ends here
                if capture.is_some() {
                    return Ok(Some(stream));
                }
                stream.write_all(STOP.as_bytes())?;
            }
            return Ok(None);
        }
        let Some(request) = Request::read(&text, key) else { return Ok(None) };
        if self.typeset(request, cancel).is_some() {
            stream.write_all(DONE.as_bytes())?;
        } else if self.broken {
            stream.write_all(STOP.as_bytes())?;
        }
        Ok(None)
    }
}

/// How to typeset the `.tex` Quarto wrote. Output goes in `.quarto`, so it doesn't collide with the project's own
/// output folder.
pub(crate) fn job(tex: &Path, engine: Option<Engine>) -> Option<Job> {
    let out = format!(".quarto/overglyph/{}", tex.file_stem()?.to_str()?);
    Some(Job::new(tex.to_owned(), engine).with_out(&out).with_path(host::tools::path()))
}

/// Puts a fresh copy in place. On Windows a copied file keeps its original time, so it wouldn't look newly generated.
pub(crate) fn place(from: &Path, to: &Path) -> io::Result<()> {
    fs::write(to, fs::read(from)?)
}

/// Whether both are the same file, however the folder is spelled.
pub fn same_place(one: &Path, other: &Path) -> bool {
    let real = |path: &Path| path.parent().and_then(|folder| folder.canonicalize().ok());
    one.file_name() == other.file_name() && real(one).is_some_and(|folder| real(other) == Some(folder))
}

/// q2 writes the theorem declarations in a different order every time, which makes the preamble look modified. Puts
/// them in a fixed order; they don't depend on each other.
fn steady(tex: Vec<u8>) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(&tex) else { return tex };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    // For those sharing a counter with another theorem, order matters
    let alone = |line: &str| {
        line.starts_with("\\newtheorem{") && line.split_once('}').is_some_and(|(_, rest)| rest.starts_with('{'))
    };
    let pair = |at: usize| {
        lines.get(at).is_some_and(|line| line.starts_with("\\theoremstyle{"))
            && lines.get(at + 1).is_some_and(|line| alone(line))
    };
    let (mut all, mut at) = (String::with_capacity(text.len()), 0);
    while at < lines.len() {
        let count = (at..).step_by(2).take_while(|at| pair(*at)).count();
        if count == 0 {
            all += lines[at];
            at += 1;
            continue;
        }
        let mut pairs: Vec<_> = lines[at..at + count * 2].chunks(2).map(|pair| pair.concat()).collect();
        pairs.sort();
        all.extend(pairs);
        at += count * 2;
    }
    all.into_bytes()
}

/// A string other programs can't guess, so they can't come to us for builds.
fn key() -> String {
    use std::hash::{BuildHasher, RandomState};
    // Every RandomState is seeded from the system's random numbers
    (0..2).map(|i| format!("{:016x}", RandomState::new().hash_one(i))).collect()
}

#[cfg(unix)]
fn link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(from, to)
}

#[cfg(not(unix))]
fn link(from: &Path, to: &Path) -> io::Result<()> {
    // On a different disk, copying is the only option
    fs::hard_link(from, to).or_else(|_| fs::copy(from, to).map(|_| ()))
}

#[cfg(test)]
mod tests {
    use overglyph_tex::log::{Level, Problem};

    use super::*;

    #[test]
    fn placed_files_are_new() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&from, "1").unwrap();
        let old = SystemTime::now() - Duration::from_secs(1000);
        fs::File::options().write(true).open(&from).unwrap().set_modified(old).unwrap();
        place(&from, &to).unwrap();
        assert!(fs::metadata(to).unwrap().modified().unwrap() > old + Duration::from_secs(500));
    }

    #[test]
    fn theorems_come_in_one_order() {
        let plain = "\\theoremstyle{plain}\n\\newtheorem{theorem}{Theorem}[section]\n";
        let other = "\\theoremstyle{definition}\n\\newtheorem{definition}{Definition}[section]\n";
        let shared = "\\theoremstyle{plain}\n\\newtheorem{lemma}[theorem]{Lemma}\n";
        let tex = |one: &str, two: &str| format!("a\n{one}{two}b\n").into_bytes();
        assert_eq!(steady(tex(plain, other)), tex(other, plain));
        assert_eq!(steady(tex(other, plain)), tex(other, plain));
        assert_eq!(steady(tex(plain, shared)), tex(plain, shared));
    }

    #[test]
    fn lets_quarto_install_what_is_missing_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut typesetter = Typesetter::new(&env::current_exe().unwrap(), dir.path()).unwrap();
        let mut ask = |message: &str| {
            let message = message.to_owned();
            typesetter.should_install(false, &[Problem { level: Level::Error, message, file: None, line: None }])
        };
        let missing = |file: &str| format!("missing packages (automatic installation disabled).\nMissing: {file}");
        assert!(!ask("something else"));
        assert!(ask(&missing("a.sty")));
        assert!(!ask(&missing("a.sty")), "装不上，不再试");
        assert!(ask(&missing("b.sty")));
    }

    #[test]
    fn reads_what_quarto_asks() {
        let read = |words: &[&str]| Request::read(&words.join("\0"), "k").map(|r| (r.engine, r.main));
        let folder = if cfg!(windows) { "C:\\d" } else { "/d" };
        let good = Some((Engine::LuaLatex, Path::new(folder).join("a b.tex")));
        assert_eq!(read(&["k", "lualatex", folder, "-halt-on-error", "-interaction=batchmode", "a b.tex"]), good);
        assert_eq!(read(&["x", "lualatex", folder, "a.tex"]), None, "口令不对");
        assert_eq!(read(&["k", "lualatex", folder, "-shell-escape", "a.tex"]), None);
        assert_eq!(read(&["k", "lualatex", folder, "../a.tex"]), None);
        assert_eq!(read(&["k", "lualatex", folder, "--version"]), None);
        assert_ne!(key(), key());
    }
}
