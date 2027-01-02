//! Lets Quarto use the engines that stand by, without changing Quarto or how it is started.
//!
//! The editor puts a folder of stand-ins at the front of the `PATH` of its terminals. They are this program under the
//! names of the engines. When Quarto runs one of them, it asks the editor through a pipe, and the editor asks
//! [`serve`](crate::serve) with [`Request::Typeset`](crate::message::Request::Typeset). So nothing has to run before
//! Quarto makes a PDF. Engines that weren't started by Quarto, and everything that can't be done, go to the real engine.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{env, fmt, fs};

use foliosync::quarto::Map;
use overglyph_quarto::engine::{self, Typesetter};
use overglyph_quarto::{Later, Live};
use quicktex::Keep;
use runner::process::{self, Cancel};
use runner::urgency;
use serde::{Deserialize, Serialize};

/// The pipe the editor listens on, and the folder with the stand-ins, separated by `|`.
const ENDPOINT: &str = "QUICKTEX_STAND_IN";

/// TeX Live's package manager.
const TLMGR: &str = "tlmgr";

/// Engines stand by for this many documents at most.
const MOST: usize = 2;

/// What a stand-in was asked to do.
#[derive(Deserialize, Serialize)]
pub struct Wanted {
    /// The name of the engine.
    engine: String,
    /// The folder it was started in.
    folder: PathBuf,
    args: Vec<String>,
    /// The `PATH` without the stand-ins.
    path: String,
    /// The document Quarto is rendering, if it says so.
    document: Option<PathBuf>,
}

impl fmt::Display for Wanted {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {:?} in {}", self.engine, self.args, self.folder.display())
    }
}

/// If the program was started as an engine, does the work and returns the exit code.
pub fn stand_in() -> Option<i32> {
    // By a Quarto that we have started ourselves. This also remembers that we can do that.
    if env::var_os(engine::ADDRESS).is_some() {
        return engine::stand_in();
    }
    let mut args = env::args_os();
    let name = PathBuf::from(args.next()?);
    let name = name.file_stem()?.to_str()?.to_lowercase();
    if !names().any(|known| known == name) {
        return None;
    }
    let args: Vec<_> = args.collect();
    if name == TLMGR {
        if args == ["--version"] && by_quarto() {
            // It asks several times for each PDF whether this succeeds, which takes long, and nothing else. There is
            // no stand-in unless it is installed.
            println!("{name}");
            return Some(0);
        }
        return Some(run_real(&name, &args));
    }
    let endpoint = env::var(ENDPOINT).unwrap_or_default();
    let (pipe, _) = endpoint.split_once('|').unwrap_or_default();
    if by_quarto() && ask(pipe, &name, &args, &real_path()).is_some() {
        return Some(0);
    }
    Some(run_real(&name, &args))
}

/// Everything that can have a stand-in.
fn names() -> impl Iterator<Item = &'static str> {
    engine::names().chain([TLMGR])
}

/// Whether Quarto started this. Its launcher sets these for everything it starts.
fn by_quarto() -> bool {
    ["QUARTO_SHARE_PATH", "QUARTO_BIN_PATH"].iter().any(|name| env::var_os(name).is_some())
}

/// Runs the program that we stand in for.
fn run_real(name: &str, args: &[OsString]) -> i32 {
    let path = real_path();
    let Some(real) = engine::find(name, &path).filter(|real| !is_this(real)) else {
        eprintln!("{name}: not found");
        return 127;
    };
    let mut real = Command::new(real);
    process::hide(&mut real);
    real.args(args).env("PATH", path).status().ok().and_then(|status| status.code()).unwrap_or(1)
}

/// The `PATH` without the stand-ins.
fn real_path() -> OsString {
    let endpoint = env::var(ENDPOINT).unwrap_or_default();
    let ours = endpoint.split_once('|').unwrap_or_default().1;
    without(&env::var_os("PATH").unwrap_or_default(), Path::new(ours))
}

/// Otherwise it would start itself for ever.
fn is_this(program: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().ok();
    env::current_exe().ok().is_some_and(|this| real(&this).is_some_and(|this| real(program) == Some(this)))
}

fn without(path: &OsStr, folder: &Path) -> OsString {
    env::join_paths(env::split_paths(path).filter(|entry| entry != folder)).unwrap_or_else(|_| path.to_owned())
}

/// Asks the editor. `None` means the real engine has to do it.
fn ask(pipe: &str, name: &str, args: &[OsString], path: &OsStr) -> Option<()> {
    let document = env::var_os("QUARTO_DOCUMENT_PATH").zip(env::var_os("QUARTO_DOCUMENT_FILE"));
    let wanted = Wanted {
        engine: name.to_owned(),
        folder: env::current_dir().ok()?,
        args: args.iter().map(|arg| arg.to_str().map(str::to_owned)).collect::<Option<_>>()?,
        path: path.to_str()?.to_owned(),
        document: document.map(|(folder, file)| Path::new(&folder).join(file)),
    };
    let mut line = serde_json::to_vec(&wanted).ok()?;
    line.push(b'\n');
    let mut stream = connect(pipe).ok()?;
    stream.write_all(&line).ok()?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).ok()?;
    (answer.trim_end() == "done").then_some(())
}

#[cfg(unix)]
fn connect(pipe: &str) -> io::Result<impl Read + Write> {
    std::os::unix::net::UnixStream::connect(pipe)
}

#[cfg(not(unix))]
fn connect(pipe: &str) -> io::Result<impl Read + Write> {
    /// All instances of the pipe are in use; a new one comes at once.
    const BUSY: i32 = 231;
    let open = || fs::File::options().read(true).write(true).open(pipe);
    for _ in 0..50 {
        match open() {
            Err(e) if e.raw_os_error() == Some(BUSY) => std::thread::sleep(std::time::Duration::from_millis(20)),
            other => return other,
        }
    }
    open()
}

/// Puts stand-ins for the engines that are installed into a folder in `cache`, and returns it.
pub fn arrange(cache: &Path) -> io::Result<PathBuf> {
    let program = env::current_exe()?;
    let folder = engine::folder(&program, cache, "engines")?;
    let path = env::var_os("PATH").unwrap_or_default();
    for name in names() {
        // Quarto would believe that it is there
        if let Some(real) = engine::find(name, &without(&path, &folder)) {
            engine::put(&program, &folder, name)?;
            engine::put_script(&real, &folder, name)?;
        }
    }
    Ok(folder)
}

/// After saving, Quarto gets this long to come with the new version.
const SAVED: Duration = Duration::from_secs(5);

/// The documents Quarto rendered lately.
#[derive(Default)]
pub struct Documents {
    /// The latest last.
    known: Mutex<Vec<Known>>,
    plan: Mutex<Plan>,
    pub cancel: Cancel,
}

struct Known {
    tex: PathBuf,
    /// The `PATH` to find TeX with.
    path: String,
    document: Option<PathBuf>,
    /// Our copy.
    pdf: PathBuf,
    typesetter: Typesetter,
}

/// When to typeset what isn't saved. Quarto writes a `.tex` next to the document, and two at a time would mix them up, so
/// ours has to stop when the user's Quarto is about to render.
#[derive(Default)]
struct Plan {
    /// What is being written, and where.
    text: Option<(PathBuf, String)>,
    /// What is running.
    live: Cancel,
    /// Until then, Quarto may come because the document was saved.
    hold: Option<Instant>,
    /// It didn't the last time.
    alone: bool,
    /// How many others are using an engine now.
    taking: usize,
}

impl Wanted {
    fn tex(&self) -> Option<PathBuf> {
        Some(self.folder.join(self.args.iter().find(|arg| !arg.starts_with('-'))?))
    }
}

/// Something was typeset.
pub struct Done {
    tex: PathBuf,
    pub pdf: PathBuf,
    /// Only once more for the same render.
    pub again: bool,
    /// What it was made from.
    pub document: Option<PathBuf>,
    /// It was not fast.
    pub why: Option<quicktex::Why>,
}

impl Documents {
    /// Typesets what Quarto wants, unless only the real engine can. `written` is from [`comes`](Self::comes).
    pub fn typeset(&self, wanted: &Wanted, written: Option<&[u8]>, keep: Keep) -> Option<Done> {
        // Quarto and the user are waiting
        let _hurry = urgency::hurry();
        let (tex, path) = (wanted.tex()?, wanted.path.clone());
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        // What was typeset while typing has ended now, and may have cleaned up in the same place
        if let Some(written) = written.filter(|written| fs::read(&tex).ok().as_deref() != Some(written)) {
            fs::write(&tex, written).ok()?;
        }
        let old = known.iter().position(|known| known.tex == tex && known.path == path).map(|at| known.remove(at));
        let mut typesetter =
            old.map_or_else(|| Typesetter::outside(wanted.path.clone().into()), |known| known.typesetter);
        typesetter.keep(keep);
        // The document Quarto names, or else one with the same name
        let near = ["qmd", "md", "ipynb", "Rmd"].map(|end| tex.with_extension(end));
        let document = wanted.document.clone().into_iter().chain(near).find(|file| file.is_file());
        let taken = typesetter.take(&wanted.engine, &wanted.folder, &wanted.args, document.as_deref(), &self.cancel);
        let why = typesetter.why;
        let done = taken.map(|taken| Done { tex: taken.tex, pdf: taken.pdf, again: taken.again, document, why });
        let (document, pdf) = done.as_ref().map(|done| (done.document.clone(), done.pdf.clone())).unwrap_or_default();
        known.push(Known { tex, path, document, pdf, typesetter });
        if known.len() > MOST {
            known.remove(0);
        }
        done
    }

    fn plan(&self) -> MutexGuard<'_, Plan> {
        self.plan.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Quarto has come. What it does goes first; call [`went`](Self::went) afterwards. Returns what it wants typeset.
    pub fn comes(&self, wanted: &Wanted) -> Option<Vec<u8>> {
        let written = wanted.tex().and_then(|tex| fs::read(tex).ok());
        let mut plan = self.plan();
        plan.live.cancel();
        plan.alone = false;
        plan.taking += 1;
        written
    }

    pub fn went(&self) {
        let mut plan = self.plan();
        plan.taking -= 1;
        plan.hold = None;
    }

    /// The user typed this.
    pub fn typed(&self, document: PathBuf, text: String) {
        self.plan().text = Some((document, text));
    }

    /// Whether there is something to typeset for [`live`](Self::live).
    pub fn pending(&self) -> bool {
        self.plan().text.is_some()
    }

    /// Doesn't typeset what was typed until now.
    pub fn forget(&self) {
        self.plan().text = None;
    }

    /// What is on disk counts again.
    pub fn discarded(&self, document: &Path) {
        let mut plan = self.plan();
        if let Some((_, text)) = plan.text.as_mut().filter(|(known, _)| known == document)
            && let Ok(saved) = fs::read_to_string(document)
        {
            *text = saved;
        }
    }

    /// The document, or one it includes, was saved, and Quarto's extension may have been told to render it then.
    pub fn saved(&self) {
        let mut plan = self.plan();
        if !plan.alone {
            plan.live.cancel();
            plan.hold = Some(Instant::now() + SAVED);
        }
    }

    /// Whether to wait for Quarto now.
    pub fn holds(&self) -> bool {
        let mut plan = self.plan();
        if plan.hold.is_some_and(|until| until <= Instant::now()) {
            // Whoever saves without rendering doesn't have to wait again
            (plan.hold, plan.alone) = (None, true);
        }
        plan.hold.is_some() || plan.taking > 0
    }

    /// Typesets what was typed last, if Quarto has rendered that document before. Returns our copy of the PDF, too.
    /// `cache` is the folder for stand-ins.
    pub fn live(&self, cache: &Path, keep: Keep, cancel: &Cancel) -> Option<(PathBuf, Live, PathBuf)> {
        let (document, text) = {
            let mut plan = self.plan();
            if plan.taking > 0 || plan.hold.is_some() {
                return None;
            }
            plan.live = cancel.clone();
            plan.text.clone()?
        };
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let found = known.iter_mut().rev().find(|known| {
            known.document.as_ref().is_some_and(|known| *known == document || engine::same_place(known, &document))
        });
        let Some(Known { pdf, typesetter, document: Some(input), .. }) = found else {
            return Some((document, Live::Later(Later::First), PathBuf::new()));
        };
        typesetter.keep(keep);
        let program = env::current_exe().and_then(|program| typesetter.with_program(&program, cache));
        let live = match program {
            Ok(()) => typesetter.live_outside(input, &text, pdf, cancel),
            Err(_) => Live::Later(Later::Never),
        };
        if let Live::Made { map: Some(map), .. } = &live {
            let _ = write_lines(map, &input.with_file_name(pdf.with_extension("tex").file_name()?), pdf);
        }
        Some((document, live, pdf.clone()))
    }

    /// Ends all engines.
    pub fn clear(&self) {
        self.known.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// Writes down next to our copy of the PDF which lines of the document each line of the `.tex` comes from: an object with
/// `tex` and the fields of [`Map`], the entries one after the other.
fn write_lines(map: &Map, tex: &Path, pdf: &Path) -> Option<()> {
    let flat = |places: &[[u32; 3]]| places.as_flattened().to_vec();
    let lines = serde_json::json!({
        "tex": tex, "files": map.files, "exact": flat(&map.exact), "near": flat(&map.near),
    });
    // Whoever reads it must not see half of it
    let (new, to) = (pdf.with_extension("lines.new"), pdf.with_extension("lines.json"));
    fs::write(&new, lines.to_string()).ok()?;
    fs::rename(new, to).ok()
}

impl Done {
    /// See [`write_lines`]. The `.tex` has to be still there, so this must come before Quarto goes on.
    pub fn write_lines(&self) -> Option<()> {
        write_lines(&Map::new(self.document.as_ref()?, &self.tex)?, &self.tex, &self.pdf)
    }
}
