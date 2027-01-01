//! Contrast (the WCAG 2 algorithm) and picking readable colors.

use crate::Rgb;

/// The minimum contrast for body text (WCAG AA).
pub const BODY: f32 = 4.5;
/// The minimum contrast for large text and control outlines (WCAG AA).
pub const LARGE: f32 = 3.0;

fn luminance(Rgb(r, g, b): Rgb) -> f32 {
    let lin = |v: u8| {
        let s = f32::from(v) / 255.0;
        if s <= 0.040_45 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// The contrast between two colors, from 1 to 21.
pub fn ratio(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Mixes `from` towards `to`; `t` is 0 to 1.
pub fn mix(from: Rgb, to: Rgb, t: f32) -> Rgb {
    let m = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    Rgb(m(from.0, to.0), m(from.1, to.1), m(from.2, to.2))
}

/// Picks the first color in order that reaches `min` on `bg`; if none does, the one with the highest contrast among
/// them, black and white.
pub fn readable(candidates: &[Rgb], bg: Rgb, min: f32) -> Rgb {
    let enough = candidates.iter().copied().find(|c| ratio(*c, bg) >= min);
    enough.unwrap_or_else(|| {
        let all = candidates.iter().copied().chain([Rgb::BLACK, Rgb::WHITE]);
        all.max_by(|a, b| ratio(*a, bg).total_cmp(&ratio(*b, bg))).unwrap_or(Rgb::BLACK)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcag_numbers() {
        assert!((ratio(Rgb::BLACK, Rgb::WHITE) - 21.0).abs() < 0.01);
        assert!((ratio(Rgb::WHITE, Rgb::WHITE) - 1.0).abs() < 0.001);
        assert!((ratio(Rgb::hex(0x777777), Rgb::WHITE) - 4.48).abs() < 0.02);
    }

    #[test]
    fn picks_the_first_readable_colour() {
        let bg = Rgb::hex(0xf0f0f0);
        let (pale, dark) = (Rgb::hex(0xe6e6e6), Rgb::hex(0x1e1e1e));
        assert_eq!(readable(&[pale, dark], bg, BODY), dark);
        assert_eq!(readable(&[pale], bg, BODY), Rgb::BLACK);
    }
}
