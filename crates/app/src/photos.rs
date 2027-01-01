//! Local images in the preview: decoded in the background and shrunk to a useful size before they are shown, instead of
//! keeping whole photos in memory.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use gpui_kit::*;
use image::{DynamicImage, ImageDecoder as _, ImageReader, RgbaImage};

/// The formats decoded here; others (animations, SVG) are left to the UI library.
const KINDS: [&str; 6] = ["png", "jpg", "jpeg", "bmp", "tif", "tiff"];
/// Widths are rounded up to a multiple of this, so that dragging a border doesn't decode again all the time.
const STEP: u32 = 256;
/// The most bytes all pictures may take together; beyond that, those not viewed for the longest time are forgotten.
const MOST: usize = 96 << 20;
/// How often to check whether a file changed.
const CHECK: Duration = Duration::from_secs(1);

/// What the file looks like, to tell whether it changed.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = path.metadata().ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// A decoded image, and whether it was shrunk.
struct Loaded {
    image: Arc<RenderImage>,
    shrunk: bool,
}

#[derive(Default)]
struct Photo {
    /// The current picture; none until it is decoded.
    now: Option<Result<Loaded, ImageCacheError>>,
    stamp: Stamp,
    /// The width it was decoded at, or is being decoded at.
    width: u32,
    waiting: bool,
    checked: Option<Instant>,
    checking: bool,
    used: u64,
}

impl Photo {
    fn bytes(&self) -> usize {
        let Some(Ok(loaded)) = &self.now else { return 0 };
        let size = loaded.image.size(0);
        size.width.0 as usize * size.height.0 as usize * 4
    }
}

/// The images that have been used.
#[derive(Default)]
pub struct Photos {
    photos: HashMap<PathBuf, Photo>,
    /// Decode one at a time, so that several large photos don't take up memory at once.
    working: Option<Task<()>>,
    /// Incremented on every use, to tell which one hasn't been used for the longest time.
    clock: u64,
}

/// Shrinks it to fit in `width` × `height`, never enlarging. If the GPU did the shrinking, thin lines would be broken
/// up.
pub fn shrink(picture: DynamicImage, width: u32, height: u32) -> Result<RenderImage, String> {
    let (w, h) = (picture.width().max(1), picture.height().max(1));
    let scale = (f64::from(width) / f64::from(w)).min(f64::from(height) / f64::from(h));
    let mut pixels = picture.into_rgba8();
    if scale < 1. {
        let side = |length: u32| ((f64::from(length) * scale).round() as u32).max(1);
        let source = Image::from_slice_u8(w, h, &mut pixels, PixelType::U8x4).map_err(|e| e.to_string())?;
        let mut small = Image::new(side(w), side(h), PixelType::U8x4);
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
        Resizer::new().resize(&source, &mut small, &options).map_err(|e| e.to_string())?;
        let (w, h) = (small.width(), small.height());
        pixels = RgbaImage::from_raw(w, h, small.into_vec()).ok_or("size")?;
    }
    // The UI library expects BGRA.
    pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Ok(RenderImage::new(vec![image::Frame::new(pixels)]))
}

fn load(path: &Path, width: u32) -> Result<Loaded, ImageCacheError> {
    let bytes = std::fs::read(path).map_err(|e| ImageCacheError::Io(Arc::new(e)))?;
    let read = || {
        let mut decoder = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?.into_decoder()?;
        // Photos taken with a phone store their orientation in the file.
        let turn = decoder.orientation()?;
        let mut picture = DynamicImage::from_decoder(decoder)?;
        picture.apply_orientation(turn);
        Ok(picture)
    };
    let picture = read().map_err(|e: image::ImageError| ImageCacheError::Image(Arc::new(e)))?;
    let shrunk = picture.width() > width;
    let image = shrink(picture, width, u32::MAX).map_err(|e| ImageCacheError::Asset(e.into()))?;
    Ok(Loaded { image: Arc::new(image), shrunk })
}

impl Photos {
    /// Whether it is decoded here.
    pub fn takes(path: &Path) -> bool {
        let extension = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        KINDS.contains(&extension.as_str())
    }

    /// Requests an image, needed at most `width` pixels wide. `None` until it is decoded; a notification follows when
    /// it is.
    pub fn get(
        &mut self,
        path: &Path,
        width: u32,
        cx: &mut Context<Self>,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.clock += 1;
        let width = width.max(1).next_multiple_of(STEP);
        let photo = self.photos.entry(path.to_owned()).or_default();
        photo.used = self.clock;
        let small = match &photo.now {
            None => true,
            Some(Ok(loaded)) => loaded.shrunk && photo.width < width,
            Some(Err(_)) => false,
        };
        if small && !(photo.waiting && photo.width >= width) {
            (photo.width, photo.waiting) = (width, true);
            self.work(cx);
        }
        self.check(path, cx);
        match self.photos[path].now.as_ref()? {
            Ok(loaded) => Some(Ok(loaded.image.clone())),
            Err(e) => Some(Err(e.clone())),
        }
    }

    /// Checks from time to time whether the file changed; if so, decodes it again and shows the old one until that is
    /// done.
    fn check(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(photo) = self.photos.get_mut(path) else { return };
        let soon = photo.checked.is_some_and(|at| at.elapsed() < CHECK);
        if photo.waiting || photo.checking || soon {
            return;
        }
        photo.checking = true;
        let path = path.to_owned();
        cx.spawn(async move |this, cx| {
            let file = path.clone();
            let new = cx.background_spawn(async move { stamp(&file) }).await;
            let _ = this.update(cx, |this, cx| {
                let Some(photo) = this.photos.get_mut(&path) else { return };
                (photo.checking, photo.checked) = (false, Some(Instant::now()));
                if new != photo.stamp && !photo.waiting {
                    photo.waiting = true;
                    this.work(cx);
                }
            });
        })
        .detach();
    }

    fn work(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        self.working = Some(cx.spawn(async move |this, cx| {
            loop {
                // Decode the most recently requested first, which is what is visible now.
                let next = this.update(cx, |this, _| {
                    let waiting = this.photos.iter().filter(|(_, photo)| photo.waiting);
                    let next =
                        waiting.max_by_key(|(_, photo)| photo.used).map(|(path, photo)| (path.clone(), photo.width));
                    if next.is_none() {
                        this.working = None;
                    }
                    next
                });
                let Ok(Some((path, width))) = next else { return };
                let file = path.clone();
                let work = cx.background_spawn(async move { (stamp(&file), load(&file, width)) });
                let (stamp, loaded) = work.await;
                let done = this.update(cx, |this, cx| {
                    let Some(photo) = this.photos.get_mut(&path) else { return };
                    // If a larger width was requested during decoding, decode once more.
                    photo.waiting = photo.width != width;
                    (photo.stamp, photo.checked) = (stamp, Some(Instant::now()));
                    if let Some(Ok(old)) = photo.now.replace(loaded) {
                        cx.drop_image(old.image, None);
                    }
                    this.forget(cx);
                    cx.notify();
                });
                if done.is_err() {
                    return;
                }
            }
        }));
    }

    /// When they take up too much, forgets those not viewed for the longest time; the few just used are always kept.
    fn forget(&mut self, cx: &mut App) {
        let mut bytes: usize = self.photos.values().map(Photo::bytes).sum();
        let mut old: Vec<_> = self.photos.iter().map(|(path, photo)| (photo.used, path.clone())).collect();
        old.sort_unstable();
        for (_, path) in old.iter().take(old.len().saturating_sub(4)) {
            if bytes <= MOST {
                return;
            }
            let Some(photo) = self.photos.remove(path) else { continue };
            bytes -= photo.bytes();
            if let Some(Ok(loaded)) = photo.now {
                cx.drop_image(loaded.image, None);
            }
        }
    }

    /// Forgets everything and frees the pictures on the GPU.
    pub fn clear(&mut self, cx: &mut App) {
        for photo in self.photos.drain().map(|(_, photo)| photo) {
            if let Some(Ok(loaded)) = photo.now {
                cx.drop_image(loaded.image, None);
            }
        }
    }

    /// How large this image is once decoded.
    pub fn size(&self, path: &Path) -> Option<(i32, i32)> {
        let Some(Ok(loaded)) = &self.photos.get(path)?.now else { return None };
        let size = loaded.image.size(0);
        Some((size.width.0, size.height.0))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::RenderImage;
    use image::{DynamicImage, RgbaImage};

    use super::{load, shrink};

    #[test]
    fn shrinks_but_never_enlarges() {
        let picture = || DynamicImage::ImageRgba8(RgbaImage::from_pixel(400, 100, image::Rgba([10, 20, 30, 255])));
        let size = |image: &RenderImage| (image.size(0).width.0, image.size(0).height.0);
        let small = shrink(picture(), 200, u32::MAX).unwrap();
        assert_eq!(size(&small), (200, 50));
        assert_eq!(small.as_bytes(0).unwrap()[..4], [30, 20, 10, 255], "蓝绿红的顺序");
        assert_eq!(size(&shrink(picture(), 1000, 10).unwrap()), (40, 10));
        assert_eq!(size(&shrink(picture(), 1000, 1000).unwrap()), (400, 100));
    }

    #[test]
    fn big_photos_are_not_kept_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("照片.jpg");
        image::RgbImage::new(3000, 2000).save(&path).unwrap();
        let loaded = load(&path, 768).unwrap();
        assert!(loaded.shrunk);
        assert_eq!(loaded.image.size(0).width.0, 768);
        std::fs::write(&path, "坏的").unwrap();
        assert!(load(&path, 768).is_err());
        assert!(load(&dir.path().join("没有.png"), 768).is_err());
    }
}
