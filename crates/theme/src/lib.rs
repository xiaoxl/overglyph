//! Colors: controls only say which role ([`Role`]) they use and never hard-code colors; there is one set each for light
//! and dark ([`Palette`]).
//!
//! States such as hovered, pressed and selected are mixed from the roles, and text colors are guaranteed to be readable
//! ([`contrast`]).
//!
//! Adapted from `theme/roles.rs` and `theme/contrast.rs` in bg-kit (xiaoxl/bg-kit 2d7a6c8): egui's color type was
//! replaced and theme files were removed; the light success and warning colors and both outline colors were adjusted
//! until readable; the dark accent was changed from gold to blue, to keep it apart from the editor's syntax colors.

pub mod contrast;

/// An opaque sRGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Black.
    pub const BLACK: Rgb = Rgb(0, 0, 0);
    /// White.
    pub const WHITE: Rgb = Rgb(255, 255, 255);

    /// From `0xrrggbb`.
    pub const fn hex(v: u32) -> Rgb {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// As `0xrrggbb`, for the UI library.
    pub const fn to_hex(self) -> u32 {
        (self.0 as u32) << 16 | (self.1 as u32) << 8 | self.2 as u32
    }
}

/// What a color is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Role {
    /// The bottom layer of the window and the gaps between panels.
    Canvas,
    /// The base of the editor, sidebar and panels.
    Surface,
    /// Menus, dialogs and buttons.
    SurfaceRaised,
    /// Body text, headings and button labels.
    Text,
    /// Secondary text: line numbers, descriptions.
    TextMuted,
    /// Outlines of input fields and controls.
    Border,
    /// Primary actions, selection, focus and links.
    Accent,
    /// Errors and destructive actions.
    Danger,
    /// Warnings.
    Warning,
    /// Completion and successful builds.
    Success,
}

/// A set of colors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette([Rgb; 10]);

impl Palette {
    /// Light.
    pub const LIGHT: Palette = Palette([
        Rgb::hex(0xe9e7e2),
        Rgb::hex(0xf6f5f2),
        Rgb::hex(0xffffff),
        Rgb::hex(0x1f1e1b),
        Rgb::hex(0x5f5b55),
        Rgb::hex(0x857f76),
        Rgb::hex(0x1d5fb8),
        Rgb::hex(0xb4231e),
        Rgb::hex(0x8a5700),
        Rgb::hex(0x236b33),
    ]);

    /// Dark.
    pub const DARK: Palette = Palette([
        Rgb::hex(0x14161a),
        Rgb::hex(0x1e222a),
        Rgb::hex(0x2a2f38),
        Rgb::hex(0xe6e6e6),
        Rgb::hex(0xa6a9b0),
        Rgb::hex(0x747c8b),
        Rgb::hex(0x6cb0f5),
        Rgb::hex(0xff8a80),
        Rgb::hex(0xe6be5a),
        Rgb::hex(0x78c878),
    ]);

    /// The color of a role.
    pub const fn get(&self, role: Role) -> Rgb {
        self.0[role as usize]
    }

    /// The background of a hovered control: slightly closer to the text color.
    pub fn hover(&self, base: Rgb) -> Rgb {
        contrast::mix(base, self.get(Role::Text), 0.10)
    }

    /// The background of a pressed control.
    pub fn pressed(&self, base: Rgb) -> Rgb {
        contrast::mix(base, self.get(Role::Text), 0.20)
    }

    /// The background of a selected item: mixed with some of the accent color.
    pub fn selected(&self, base: Rgb) -> Rgb {
        contrast::mix(base, self.get(Role::Accent), 0.22)
    }

    /// Separators: fainter than outlines.
    pub fn separator(&self) -> Rgb {
        contrast::mix(self.get(Role::Border), self.get(Role::Surface), 0.6)
    }

    /// Text on top of `bg`: the body text color if readable, otherwise black or white.
    pub fn text_on(&self, bg: Rgb) -> Rgb {
        contrast::readable(&[self.get(Role::Text)], bg, contrast::BODY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contrast::{BODY, LARGE, ratio};

    const THEMES: [(&str, Palette); 2] = [("浅色", Palette::LIGHT), ("深色", Palette::DARK)];

    #[test]
    fn text_is_readable_on_every_background() {
        for (name, p) in THEMES {
            for bg in [Role::Canvas, Role::Surface, Role::SurfaceRaised] {
                for fg in [Role::Text, Role::TextMuted, Role::Accent, Role::Danger, Role::Warning, Role::Success] {
                    let r = ratio(p.get(fg), p.get(bg));
                    assert!(r >= BODY, "{name} {fg:?} 在 {bg:?} 上只有 {r:.2}");
                }
                let r = ratio(p.get(Role::Border), p.get(bg));
                assert!(r >= LARGE, "{name} 轮廓在 {bg:?} 上只有 {r:.2}");
            }
        }
    }

    #[test]
    fn text_stays_readable_in_every_state() {
        for (name, p) in THEMES {
            for base in [Role::Surface, Role::SurfaceRaised].map(|r| p.get(r)) {
                for bg in [p.hover(base), p.pressed(base), p.selected(base)] {
                    assert_ne!(bg, base, "{name}：状态要看得出来");
                    let r = ratio(p.get(Role::Text), bg);
                    assert!(r >= BODY, "{name} 只有 {r:.2}");
                }
            }
            for bg in [Role::Accent, Role::Danger].map(|r| p.get(r)) {
                assert!(ratio(p.text_on(bg), bg) >= BODY, "{name}：强调色按钮上的字");
            }
        }
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(Rgb::hex(0x12_ab_ff), Rgb(0x12, 0xab, 0xff));
        assert_eq!(Rgb::hex(0x12_ab_ff).to_hex(), 0x12_ab_ff);
    }
}
