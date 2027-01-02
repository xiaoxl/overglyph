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
use std::sync::{Mutex, PoisonError};
use std::{env, fmt, fs};

use foliosync::quarto::Map;
use overglyph_quarto::engine::{self, Typesetter};
use quicktex::Keep;
use runner::process::{self, Cancel};
use runner::urgency;
use serde::{Deserialize, Serialize};

/// The pipe the editor listens on, and the folder with the stand-ins, separated by `|`.
const ENDPOINT: &str = "QUICKTEX_STAND_IN";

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
    let mut args = env::args_os();
    let name = PathBuf::from(args.next()?);
    let name = name.file_stem()?.to_str()?.to_lowercase();
    if !engine::names().any(|engine| engine == name) {
        return None;
    }
    let args: Vec<_> = args.collect();
    let endpoint = env::var(ENDPOINT).unwrap_or_default();
    let (pipe, ours) = endpoint.split_once('|').unwrap_or_default();
    let path = without(&env::var_os("PATH").unwrap_or_default(), Path::new(ours));
    if ask(pipe, &name, &args, &path).is_some() {
        return Some(0);
    }
    let Some(real) = engine::find(&name, &path).filter(|real| !is_this(real)) else {
        eprintln!("{name}: not found");
        return Some(127);
    };
    let mut real = Command::new(real);
    process::hide(&mut real);
    Some(real.args(&args).env("PATH", path).status().ok().and_then(|status| status.code()).unwrap_or(1))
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
    // Its launcher sets this for everything it starts
    env::var_os("QUARTO_SHARE_PATH").or_else(|| env::var_os("QUARTO_BIN_PATH"))?;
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
    for name in engine::names() {
        // Quarto would believe that it is there
        if engine::find(name, &without(&path, &folder)).is_some() {
            engine::put(&program, &folder, name)?;
        }
    }
    Ok(folder)
}

/// The documents Quarto rendered lately, the latest last.
#[derive(Default)]
pub struct Documents {
    /// By their `.tex` and the `PATH` to find TeX with.
    known: Mutex<Vec<((PathBuf, String), Typesetter)>>,
    pub cancel: Cancel,
}

/// Something was typeset.
pub struct Done {
    tex: PathBuf,
    pub pdf: PathBuf,
    /// Only once more for the same render.
    pub again: bool,
    /// It was not fast.
    pub why: Option<quicktex::Why>,
}

impl Documents {
    /// Typesets what Quarto wants, unless only the real engine can.
    pub fn typeset(&self, wanted: &Wanted, keep: Keep) -> Option<Done> {
        // Quarto and the user are waiting
        let _hurry = urgency::hurry();
        let file = wanted.args.iter().find(|arg| !arg.starts_with('-'))?;
        let key = (wanted.folder.join(file), wanted.path.clone());
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let old = known.iter().position(|(known, _)| *known == key).map(|at| known.remove(at).1);
        let mut typesetter = old.unwrap_or_else(|| Typesetter::outside(Some(wanted.path.clone().into())));
        typesetter.keep(keep);
        let taken = typesetter.take(&wanted.engine, &wanted.folder, &wanted.args, &self.cancel);
        let why = typesetter.why;
        known.push((key, typesetter));
        if known.len() > MOST {
            known.remove(0);
        }
        taken.map(|taken| Done { tex: taken.tex, pdf: taken.pdf, again: taken.again, why })
    }

    /// Ends all engines.
    pub fn clear(&self) {
        self.known.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// Writes down next to our copy of the PDF which lines of the document each line of the `.tex` comes from: an object with
/// `tex` and the fields of [`Map`], the entries one after the other.
pub fn write_lines(document: &Path, tex: &Path, pdf: &Path) -> Option<()> {
    let map = Map::new(document, tex)?;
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
    /// The document this was made from: the one Quarto names, or else one with the same name.
    pub fn document(&self, wanted: &Wanted) -> Option<PathBuf> {
        let near = || ["qmd", "md", "ipynb", "Rmd"].map(|end| self.tex.with_extension(end)).into_iter();
        wanted.document.clone().into_iter().chain(near()).find(|file| file.is_file())
    }

    /// See [`write_lines`]. The `.tex` has to be still there, so this must come before Quarto goes on.
    pub fn write_lines(&self, document: &Path) {
        let _ = write_lines(document, &self.tex, &self.pdf);
    }
}
