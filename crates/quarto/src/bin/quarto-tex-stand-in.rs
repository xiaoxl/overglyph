//! The stand-in for tests only; normally the stand-in is Overglyph itself.

fn main() {
    std::process::exit(overglyph_quarto::engine::stand_in().unwrap_or(2));
}
