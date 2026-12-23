//! 预览里的本地图片：在后台解码，缩到用得着的大小再显示，不把整张照片放进内存。

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use gpui_kit::*;
use image::{DynamicImage, ImageDecoder as _, ImageReader, RgbaImage};

/// 由这里解码的格式；别的（动图、SVG）交给界面库。
const KINDS: [&str; 6] = ["png", "jpg", "jpeg", "bmp", "tif", "tiff"];
/// 宽度往上凑整，免得一拖边框就重新解码。
const STEP: u32 = 256;
/// 画面一共最多占多少字节；超过时忘掉最久没看的。
const MOST: usize = 96 << 20;
/// 隔多久看一次文件有没有变。
const CHECK: Duration = Duration::from_secs(1);

/// 文件的样子，用来看有没有变。
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = path.metadata().ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// 解好的图片，和它有没有缩小过。
struct Loaded {
    image: Arc<RenderImage>,
    shrunk: bool,
}

#[derive(Default)]
struct Photo {
    /// 现在的画面；还没有解好时没有。
    now: Option<Result<Loaded, ImageCacheError>>,
    stamp: Stamp,
    /// 按多宽解的，或者正在解。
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

/// 用过的图片。
#[derive(Default)]
pub struct Photos {
    photos: HashMap<PathBuf, Photo>,
    /// 一张一张解，免得好几张大照片同时占着内存。
    working: Option<Task<()>>,
    /// 每用一次加一，用来看谁最久没用。
    clock: u64,
}

/// 缩小到能放进 `width` × `height`，不放大。直接让显卡缩小，细线会断断续续。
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
    // 界面库要的是 BGRA
    pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Ok(RenderImage::new(vec![image::Frame::new(pixels)]))
}

fn load(path: &Path, width: u32) -> Result<Loaded, ImageCacheError> {
    let bytes = std::fs::read(path).map_err(|e| ImageCacheError::Io(Arc::new(e)))?;
    let read = || {
        let mut decoder = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?.into_decoder()?;
        // 手机拍的照片，方向写在文件里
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
    /// 是不是由这里解码。
    pub fn takes(path: &Path) -> bool {
        let extension = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        KINDS.contains(&extension.as_str())
    }

    /// 要一张图片，最多用得着 `width` 像素宽。还没有解好时是 `None`，解好以后会通知。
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

    /// 隔一会儿看看文件变了没有；变了就重新解，解好以前先显示旧的。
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
                // 先解最近要的，也就是现在看得见的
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
                    // 解的时候又要更宽的，就再解一次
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

    /// 占得太多时，忘掉最久没看的；刚用过的几张总是留着。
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

    /// 全部忘掉，释放显卡里的画面。
    pub fn clear(&mut self, cx: &mut App) {
        for photo in self.photos.drain().map(|(_, photo)| photo) {
            if let Some(Ok(loaded)) = photo.now {
                cx.drop_image(loaded.image, None);
            }
        }
    }

    /// 这张解好以后有多大。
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
