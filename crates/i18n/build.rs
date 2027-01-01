//! Generates `Msg` and the two text tables; see `codegen.rs`.

include!("codegen.rs");

fn main() {
    for f in ["codegen.rs", "lang/zh.toml", "lang/en.toml"] {
        println!("cargo::rerun-if-changed={f}");
    }
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("cannot read {p}: {e}"));
    let code = render(&read("lang/zh.toml"), &read("lang/en.toml")).unwrap_or_else(|e| panic!("\n{e}\n"));
    let out = std::path::Path::new(&std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("msg.rs");
    std::fs::write(&out, code).unwrap_or_else(|e| panic!("cannot write {}: {e}", out.display()));
}
