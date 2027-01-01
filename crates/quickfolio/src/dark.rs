//! Dark pages: light and dark trade places, while colors stay recognizable and photos stay as they are.

use crate::text::Area;

/// The color of the paper: blue, green, red.
pub type Paper = [u8; 3];

/// White text would be too harsh.
const INK: f32 = 228.;

/// Darkens an image in blue, green, red, alpha, leaving out `photos` (left, top, right, bottom in pixels).
pub(crate) fn darken(bgra: &mut [u8], width: usize, paper: Paper, photos: &[[usize; 4]]) {
    if width == 0 {
        return;
    }
    let scale = paper.map(|low| (INK - f32::from(low)) / 255.);
    let low = paper.map(f32::from);
    for (y, row) in bgra.chunks_mut(width * 4).enumerate() {
        let mut here: Vec<_> =
            photos.iter().filter(|[_, top, _, bottom]| (*top..*bottom).contains(&y)).map(|p| (p[0], p[2])).collect();
        here.sort_unstable();
        let mut from = 0;
        for (left, right) in here.into_iter().chain([(width, width)]) {
            if left > from {
                turn(&mut row[from * 4..left.min(width) * 4], low, scale);
            }
            from = from.max(right.min(width));
        }
    }
}

fn turn(row: &mut [u8], low: [f32; 3], scale: [f32; 3]) {
    for pixel in row.as_chunks_mut::<4>().0 {
        // Most of a page is paper
        if pixel[..3] == [255; 3] {
            (pixel[0], pixel[1], pixel[2]) = (low[0] as u8, low[1] as u8, low[2] as u8);
            continue;
        }
        let color = [pixel[0], pixel[1], pixel[2]].map(f32::from);
        // Moving all three by the same amount turns the brightness around and keeps the hue
        let more = 255. - 2. * (0.114 * color[0] + 0.587 * color[1] + 0.299 * color[2]);
        for i in 0..3 {
            pixel[i] = (low[i] + (color[i] + more).clamp(0., 255.) * scale[i]).round() as u8;
        }
    }
}

/// Where this picture is in an image whose corner is at `corner`, in pixels.
pub(crate) fn place(area: Area, scale: f32, corner: (u32, u32), size: (usize, usize)) -> [usize; 4] {
    // Pixels only partly covered belong to the picture: turned around, they would be a bright rim
    let at = |v: f32, corner: u32, size: usize| ((v - corner as f32).max(0.) as usize).min(size);
    let low = |v: f32| (v * scale + 0.01).floor();
    let high = |v: f32| (v * scale - 0.01).ceil();
    [
        at(low(area.x), corner.0, size.0),
        at(low(area.y), corner.1, size.1),
        at(high(area.x + area.w), corner.0, size.0),
        at(high(area.y + area.h), corner.1, size.1),
    ]
}

/// Whether what is there is a photo and not a plot or a scan: hardly any of it is white.
pub(crate) fn is_photo(bgra: &[u8], width: usize, [left, top, right, bottom]: [usize; 4]) -> bool {
    let (mut all, mut white) = (0, 0);
    for y in (top..bottom).step_by(3) {
        for x in (left..right).step_by(3) {
            let at = (y * width + x) * 4;
            all += 1;
            white += usize::from(bgra[at..at + 3].iter().all(|v| *v > 240));
        }
    }
    all > 0 && white * 4 < all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_brightness_around() {
        let dark = |pixel: [u8; 3]| {
            let mut all = [pixel[2], pixel[1], pixel[0], 255];
            darken(&mut all, 1, [30, 30, 30], &[]);
            [all[2], all[1], all[0]]
        };
        assert_eq!(dark([255; 3]), [30; 3]);
        assert_eq!(dark([0; 3]), [228; 3]);
        let [r, g, b] = dark([0, 0, 255]);
        assert!(b > 200 && r > 150 && g > 150 && b > r, "a blue link is readable: {r} {g} {b}");
        let [r, g, b] = dark([200, 0, 0]);
        assert!(r > 200 && g < r && b < r, "red stays red");
    }

    #[test]
    fn leaves_photos_alone() {
        let mut image = [[255, 255, 255, 255], [90, 80, 70, 255], [90, 80, 70, 255], [0, 0, 0, 255]].concat().repeat(4);
        let area = place(Area { x: 0.5, y: 0.5, w: 1., h: 1. }, 2., (0, 0), (4, 4));
        assert_eq!(area, [1, 1, 3, 3]);
        assert!(is_photo(&image, 4, area) && !is_photo(&image, 4, [0, 0, 1, 4]));
        darken(&mut image, 4, [0; 3], &[area]);
        let pixel = |x: usize, y: usize| image[(y * 4 + x) * 4];
        assert_eq!((pixel(1, 1), pixel(2, 2), pixel(0, 1), pixel(3, 1)), (90, 90, 0, 228));
        assert_ne!(pixel(1, 0), 90);
    }
}
