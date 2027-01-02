//! Where to look for programs. A program that remembers its own places, as Overglyph does, says so with [`look_in`];
//! otherwise it is the `PATH`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// Whom to ask. It is asked each time, because the user can choose others while the program runs.
#[derive(Clone, Copy)]
pub struct Places {
    /// The `PATH` to start programs with; `None` if it is the usual one.
    pub path: fn() -> Option<OsString>,
    /// The `latexmk` that was chosen.
    pub latexmk: fn() -> Option<PathBuf>,
}

static PLACES: OnceLock<Places> = OnceLock::new();

/// Asks these from now on. Only the first call counts.
pub fn look_in(places: Places) {
    let _ = PLACES.set(places);
}

pub(crate) fn path() -> Option<OsString> {
    PLACES.get().and_then(|places| (places.path)())
}

pub(crate) fn latexmk() -> Option<PathBuf> {
    PLACES.get().and_then(|places| (places.latexmk)())
}

pub(crate) fn command(name: &str) -> Command {
    let mut command = Command::new(name);
    if let Some(path) = path() {
        command.env("PATH", path);
    }
    command
}
