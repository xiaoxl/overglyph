//! Turns pasted pictures into files that the text can use.

use std::path::{Path, PathBuf};

use i18n::{Msg, t};
use overglyph_core::language::Language;
use overglyph_core::picture::{self, Failure, Rules, Source};

use crate::editor::Pasted;

/// The rules for this kind of document, now.
pub fn rules(folder: &str, name: &str) -> Rules {
    let now = jiff::Zoned::now();
    Rules {
        folder: folder.to_owned(),
        name: name.to_owned(),
        date: now.strftime("%Y%m%d").to_string(),
        time: now.strftime("%H%M%S").to_string(),
    }
}

/// Stores a picture and returns its location, see [`picture::store`].
pub fn store(
    pasted: Pasted,
    language: Language,
    rules: &Rules,
    base: &Path,
    project: Option<&Path>,
) -> Result<PathBuf, String> {
    let source = match pasted {
        Pasted::File(path) => Source::File(path),
        Pasted::Image(image) => {
            let extension = match image.format().mime_type().rsplit('/').next().unwrap_or_default() {
                "jpeg" => "jpg",
                "svg+xml" => "svg",
                other => other,
            };
            Source::Content(image.bytes().to_vec(), extension.to_owned())
        }
    };
    picture::store(source, language, rules, base, project).map_err(|failure| match failure {
        Failure::Svg => t(Msg::NoticePictureSvg).to_owned(),
        Failure::Other(e) => e,
    })
}
