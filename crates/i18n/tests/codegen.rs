//! Mismatched language files must be an error; they must not compile with texts missing.

include!("../codegen.rs");

#[test]
fn reports_every_mismatch() {
    let zh = "a = \"甲 {n}\"\nb = \"乙\"\n[menu]\nopen_file = \"打开\"\n";
    let en = "a = \"A {m}\"\nextra = \"x\"\n[menu]\nopen_file = \"Open\"\n";
    let err = render(zh, en).unwrap_err();
    for part in ["a: the placeholders differ", "missing in en.toml: b", "missing in zh.toml: extra"] {
        assert!(err.contains(part), "{part} is not in: {err}");
    }
}

#[test]
fn rejects_ids_that_share_a_name() {
    let same = "a_b = \"x\"\n[a]\nb = \"y\"\n";
    assert!(render(same, same).unwrap_err().contains("give the same name"));
}

#[test]
fn rejects_values_that_are_not_text() {
    assert!(render("a = 1", "a = \"x\"").unwrap_err().contains("should be a string"));
}

#[test]
fn generates_one_variant_per_id() {
    let src = "[menu]\nopen_file = \"x\"\n";
    let code = render(src, src).unwrap();
    assert!(code.contains("MenuOpenFile,"));
    assert!(code.contains("static ZH: [&str; 1]") && code.contains("static EN: [&str; 1]"));
}
