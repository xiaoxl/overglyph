//! Remembers what `jupyter --version` says.
//!
//! Before running Python code, q2 starts `jupyter --version` only to see whether it is installed, which loads much of
//! Jupyter and takes longer than everything else for a short document. A stand-in with that name gives the answer from
//! last time as long as the installation hasn't changed. Everything else goes to the real `jupyter`.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::SystemTime;
use std::{env, fs};

use runner::process;

use crate::engine;

/// Where the stand-in and the answers are.
const FOLDER: &str = "OVERGLYPH_JUPYTER";

pub(crate) const NAME: &str = "jupyter";

/// Our program, and where to keep things.
static PLACES: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

/// Turns this on for every q2 started from now on. `program` has [`engine::stand_in`].
pub fn enable(program: &Path, cache: &Path) {
    let _ = PLACES.set((program.to_owned(), cache.to_owned()));
}

/// Same as [`remember`], if turned on. If anything goes wrong, q2 just asks the real one.
pub(crate) fn apply(command: &mut Command) {
    if let Some((program, cache)) = PLACES.get() {
        let _ = remember(command, program, cache);
    }
}

/// Lets `command` find the stand-in first, if Jupyter is installed. `program` has [`engine::stand_in`].
pub fn remember(command: &mut Command, program: &Path, cache: &Path) -> io::Result<()> {
    let path = engine::path_of(command);
    if engine::find(NAME, &path).is_none() {
        return Ok(());
    }
    let folder = engine::folder(program, cache, NAME)?;
    engine::put(program, &folder, NAME)?;
    let all = env::join_paths([folder.clone()].into_iter().chain(env::split_paths(&path)));
    command.env("PATH", all.map_err(io::Error::other)?).env(FOLDER, folder);
    Ok(())
}

/// Python code could not be run, so asks the real one again next time.
pub(crate) fn forget() {
    let Some((_, cache)) = PLACES.get() else { return };
    let inside = |folder: PathBuf| fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
    let ours = |path: &PathBuf| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("jupyter-"));
    for file in inside(cache.to_owned()).filter(ours).flat_map(inside) {
        if file.extension().is_some_and(|end| end == "txt") {
            let _ = fs::remove_file(file);
        }
    }
}

/// What the stand-in does. Returns the exit code.
pub(crate) fn stand_in(args: &[OsString]) -> i32 {
    // Not told where we are, and must not start ourselves again and again
    let (Some(folder), Some(path)) = (env::var_os(FOLDER).map(PathBuf::from), env::var_os("PATH")) else { return 1 };
    let others = env::split_paths(&path).filter(|other| *other != folder);
    let Ok(path) = env::join_paths(others) else { return 1 };
    let Some(real) = engine::find(NAME, &path) else { return 1 };
    let mut command = Command::new(&real);
    process::hide(&mut command);
    command.args(args).env("PATH", path).env_remove(FOLDER);
    if args != [OsStr::new("--version")] {
        return command.status().ok().and_then(|status| status.code()).unwrap_or(1);
    }
    let state = state(&real);
    let file = folder.join(format!("{:016x}.txt", hash(&real)));
    let known = fs::read(&file).ok();
    if let Some(said) = known.as_ref().and_then(|known| known.strip_prefix(state.as_bytes())) {
        return say(said, &[], 0);
    }
    let Ok(output) = command.output() else { return 1 };
    if output.status.success() {
        // Another one may be reading it
        let new = folder.join(format!("{}.new", std::process::id()));
        let all = [state.as_bytes(), &output.stdout].concat();
        if fs::write(&new, all).and_then(|()| fs::rename(&new, &file)).is_err() {
            let _ = fs::remove_file(new);
        }
    }
    say(&output.stdout, &output.stderr, output.status.code().unwrap_or(1))
}

fn say(out: &[u8], err: &[u8], code: i32) -> i32 {
    let said = io::stdout().write_all(out).and_then(|()| io::stdout().flush());
    let said = said.and_then(|()| io::stderr().write_all(err));
    if said.is_ok() { code } else { 1 }
}

/// Changes whenever a Python package is installed, updated or removed next to this `jupyter`.
fn state(real: &Path) -> String {
    let mut places = vec![real.to_owned()];
    for real in [Some(real.to_owned()), real.canonicalize().ok()].into_iter().flatten() {
        let Some(folder) = real.parent() else { continue };
        places.push(folder.to_owned());
        let Some(root) = folder.parent() else { continue };
        places.extend([root.join("Lib/site-packages"), root.join("site-packages")]);
        for python in fs::read_dir(root.join("lib")).into_iter().flatten().flatten() {
            if python.file_name().to_string_lossy().starts_with("python") {
                places.extend(["site-packages", "dist-packages"].map(|name| python.path().join(name)));
            }
        }
    }
    places.sort();
    places.dedup();
    let mut all = String::new();
    for place in places {
        let Ok(data) = fs::metadata(&place) else { continue };
        let time = data.modified().ok().and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok());
        all += &format!("{} {} {}\n", place.display(), data.len(), time.unwrap_or_default().as_nanos());
    }
    all + "\n"
}

fn hash(path: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}
