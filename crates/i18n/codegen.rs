// 从 lang/zh.toml 和 lang/en.toml 生成文本 ID 枚举 `Msg` 和两张文本表。build.rs 和测试都用这个文件。
//
// 改自 bg-kit 的 crates/bg_i18n/src/codegen.rs（xiaoxl/bg-kit 2d7a6c8）。原版在运行时读语言文件、缺的回退到
// 主语言；这里只有两种固定的语言，都在编译时读：漏翻译、多余的条目、占位符对不上都让编译失败。

use std::collections::BTreeMap;
use std::fmt::Write as _;

type Entries = BTreeMap<String, String>;

fn flatten(source: &str, prefix: &str, table: &toml::Table, out: &mut Entries) -> Result<(), String> {
    for (k, v) in table {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            toml::Value::String(s) => {
                out.insert(key, s.clone());
            }
            toml::Value::Table(t) => flatten(source, &key, t, out)?,
            other => return Err(format!("{source}：{key} 应该是字符串，实际是 {other}")),
        }
    }
    Ok(())
}

fn parse(source: &str, text: &str) -> Result<Entries, String> {
    let table: toml::Table = text.parse().map_err(|e| format!("{source} 格式不对：{e}"))?;
    let mut out = Entries::new();
    flatten(source, "", &table, &mut out)?;
    Ok(out)
}

/// `menu.open_file` → `MenuOpenFile`。
fn variant_name(key: &str) -> String {
    key.split(['.', '_'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            c.next().map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + c.as_str())
        })
        .collect()
}

/// `{名字}` 形式的占位符，排序去重。
fn placeholders(s: &str) -> Vec<&str> {
    let mut out: Vec<&str> = s.split('{').skip(1).filter_map(|p| p.split_once('}').map(|(n, _)| n)).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// 生成的代码；两种语言对不上时，错误里列出全部问题。
fn render(zh: &str, en: &str) -> Result<String, String> {
    let zh = parse("zh.toml", zh)?;
    let en = parse("en.toml", en)?;

    let mut problems = Vec::new();
    let mut names: BTreeMap<String, &str> = BTreeMap::new();
    for (key, text) in &zh {
        match en.get(key) {
            None => problems.push(format!("en.toml 缺少 {key}")),
            Some(t) if placeholders(t) != placeholders(text) => {
                problems.push(format!("{key}：中英文的占位符不一样"));
            }
            Some(_) => {}
        }
        if let Some(old) = names.insert(variant_name(key), key) {
            problems.push(format!("{old} 和 {key} 生成的名字相同"));
        }
    }
    problems.extend(en.keys().filter(|k| !zh.contains_key(*k)).map(|k| format!("zh.toml 缺少 {k}")));
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }

    let mut code = String::from(
        "/// 全部界面文字的 ID，由 `lang/zh.toml` 生成。\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n#[repr(u16)]\npub enum Msg {\n",
    );
    for (key, text) in &zh {
        let _ = writeln!(code, "    /// `{key}`：{}\n    {},", text.replace('\n', " "), variant_name(key));
    }
    code.push_str("}\n");
    for (name, table) in [("ZH", &zh), ("EN", &en)] {
        let _ = writeln!(code, "static {name}: [&str; {}] = [", table.len());
        for text in table.values() {
            let _ = writeln!(code, "    {text:?},");
        }
        code.push_str("];\n");
    }
    Ok(code)
}
