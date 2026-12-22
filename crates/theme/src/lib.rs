//! 颜色：控件只说自己用哪个角色（[`Role`]），不写死颜色；浅色和深色各一套（[`Palette`]）。
//!
//! 悬停、按下、选中这些状态由角色混出来，字的颜色保证看得清（[`contrast`]）。
//!
//! 改自 bg-kit 的 `theme/roles.rs`、`theme/contrast.rs`（xiaoxl/bg-kit 2d7a6c8）：换掉了 egui 的颜色类型，
//! 去掉了主题文件；浅色的完成色、警告色和两套轮廓色调到够看清；深色的强调色从金色改成蓝色，和编辑器的语法颜色分开。

pub mod contrast;

/// 不透明的 sRGB 颜色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// 黑。
    pub const BLACK: Rgb = Rgb(0, 0, 0);
    /// 白。
    pub const WHITE: Rgb = Rgb(255, 255, 255);

    /// `0xrrggbb`。
    pub const fn hex(v: u32) -> Rgb {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// `0xrrggbb`，交给界面库用。
    pub const fn to_hex(self) -> u32 {
        (self.0 as u32) << 16 | (self.1 as u32) << 8 | self.2 as u32
    }
}

/// 颜色的用途。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Role {
    /// 窗口最底层、面板之间的间隙。
    Canvas,
    /// 编辑区、侧栏、面板的底。
    Surface,
    /// 菜单、弹窗、按钮。
    SurfaceRaised,
    /// 正文、标题、按钮的字。
    Text,
    /// 次要的字：行号、说明。
    TextMuted,
    /// 输入框和控件的轮廓。
    Border,
    /// 主要操作、选中、焦点、链接。
    Accent,
    /// 错误、破坏性操作。
    Danger,
    /// 警告。
    Warning,
    /// 完成、编译成功。
    Success,
}

/// 一套颜色。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette([Rgb; 10]);

impl Palette {
    /// 浅色。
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

    /// 深色。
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

    /// 一个角色的颜色。
    pub const fn get(&self, role: Role) -> Rgb {
        self.0[role as usize]
    }

    /// 控件悬停时的底：往字的颜色靠一点。
    pub fn hover(&self, base: Rgb) -> Rgb {
        contrast::mix(base, self.get(Role::Text), 0.10)
    }

    /// 控件按下时的底。
    pub fn pressed(&self, base: Rgb) -> Rgb {
        contrast::mix(base, self.get(Role::Text), 0.20)
    }

    /// 选中项的底：混进一些强调色。
    pub fn selected(&self, base: Rgb) -> Rgb {
        contrast::mix(base, self.get(Role::Accent), 0.22)
    }

    /// 分隔线：比轮廓淡。
    pub fn separator(&self) -> Rgb {
        contrast::mix(self.get(Role::Border), self.get(Role::Surface), 0.6)
    }

    /// 压在 `bg` 上的字：优先用正文颜色，看不清时用黑或白。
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
