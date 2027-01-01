//! 只给测试用的替身；平时的替身是 Overglyph 自己。

fn main() {
    std::process::exit(overglyph_quarto::engine::stand_in().unwrap_or(2));
}
