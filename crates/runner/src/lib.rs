//! Runs external programs. Depends on nothing else here, so `quicktex` can be used without the rest.
//!
//! - [`process`]: starting, waiting and cancelling;
//! - [`urgency`]: how urgent the programs used for building are.

pub mod process;
pub mod urgency;

use std::path::Path;

/// Returns whether the program is part of TinyTeX, or a link to it.
pub fn is_tinytex(program: &Path) -> bool {
    let named = |path: &Path| {
        let names = path.components().filter_map(|part| part.as_os_str().to_str());
        names.into_iter().any(|name| name.trim_start_matches('.').eq_ignore_ascii_case("TinyTeX"))
    };
    named(program) || program.canonicalize().is_ok_and(|path| named(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_tinytex() {
        for (path, tiny) in
            [("/home/a/.TinyTeX/bin/x/tlmgr", true), ("/a/TinyTeX/bin/t", true), ("/a/texlive/t", false)]
        {
            assert_eq!(is_tinytex(Path::new(path)), tiny, "{path}");
        }
    }
}
