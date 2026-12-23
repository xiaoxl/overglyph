//! 把粘贴进来的图片变成正文能用的文件。

use std::path::{Path, PathBuf};

use i18n::{Msg, t};
use overglyph_core::language::Language;
use overglyph_core::picture::{clean, unnamed, write_new};

use crate::editor::Pasted;

/// 能当图片插入的文件。
const PICTURES: [&str; 11] = ["png", "jpg", "jpeg", "pdf", "eps", "svg", "gif", "webp", "bmp", "tif", "tiff"];

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// 是不是图片文件，按扩展名看。
pub fn is_picture(path: &Path) -> bool {
    PICTURES.contains(&extension(path).as_str())
}

/// 不用转换就能插入。
fn usable(extension: &str, language: Language) -> bool {
    match extension {
        "png" | "jpg" | "jpeg" | "pdf" | "eps" => true,
        "svg" | "gif" | "webp" => language != Language::Latex,
        _ => false,
    }
}

/// 存好一张图片，返回它的位置。`folder` 是图片文件夹；
/// `project` 里已经有的文件不再复制。
pub fn store(pasted: Pasted, language: Language, folder: &Path, project: &Path) -> Result<PathBuf, String> {
    let (bytes, extension, stem) = match pasted {
        Pasted::File(path) => {
            let (extension, stem) =
                (extension(&path), path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
            let inside = overglyph_core::project::contains(project, &path);
            if inside && usable(&extension, language) && clean(&stem) == stem {
                return Ok(path);
            }
            (std::fs::read(&path).map_err(|e| e.to_string())?, extension, Some(stem))
        }
        Pasted::Image(image) => {
            let extension = image.format().mime_type().rsplit('/').next().unwrap_or_default().to_owned();
            let extension = match extension.as_str() {
                "jpeg" => "jpg".to_owned(),
                "svg+xml" => "svg".to_owned(),
                _ => extension,
            };
            (image.bytes().to_vec(), extension, None)
        }
    };
    let (bytes, extension) = if usable(&extension, language) {
        (bytes, extension)
    } else if extension == "svg" {
        return Err(t(Msg::NoticePictureSvg).to_owned());
    } else {
        (to_png(&bytes)?, "png".to_owned())
    };
    let (dir, stem) = match stem {
        Some(stem) => (folder.to_owned(), clean(&stem)),
        None => {
            let now = jiff::Zoned::now();
            unnamed(folder, &now.strftime("%Y-%m-%d").to_string(), &now.strftime("%H%M%S").to_string())
        }
    };
    write_new(&dir, &stem, &extension, &bytes).map_err(|e| e.to_string())
}

fn to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let mut out = std::io::Cursor::new(vec![]);
    image.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}
