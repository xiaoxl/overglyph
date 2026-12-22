//! 语言文件对不上时必须报错，不能带着缺的文字编译过去。

include!("../codegen.rs");

#[test]
fn reports_every_mismatch() {
    let zh = "a = \"甲 {n}\"\nb = \"乙\"\n[menu]\nopen_file = \"打开\"\n";
    let en = "a = \"A {m}\"\nextra = \"x\"\n[menu]\nopen_file = \"Open\"\n";
    let err = render(zh, en).unwrap_err();
    for part in ["a：中英文的占位符不一样", "en.toml 缺少 b", "zh.toml 缺少 extra"] {
        assert!(err.contains(part), "{part} 不在：{err}");
    }
}

#[test]
fn rejects_ids_that_share_a_name() {
    let same = "a_b = \"x\"\n[a]\nb = \"y\"\n";
    assert!(render(same, same).unwrap_err().contains("生成的名字相同"));
}

#[test]
fn rejects_values_that_are_not_text() {
    assert!(render("a = 1", "a = \"x\"").unwrap_err().contains("应该是字符串"));
}

#[test]
fn generates_one_variant_per_id() {
    let src = "[menu]\nopen_file = \"x\"\n";
    let code = render(src, src).unwrap();
    assert!(code.contains("MenuOpenFile,"));
    assert!(code.contains("static ZH: [&str; 1]") && code.contains("static EN: [&str; 1]"));
}
