// Generates the text id enum `Msg` and the two text tables from lang/zh.toml and lang/en.toml. Used by both build.rs
// and the tests.
//
// Adapted from crates/bg_i18n/src/codegen.rs in bg-kit (xiaoxl/bg-kit 2d7a6c8). The original read the language files at
// run time and fell back to the main language for missing texts. Here there are only two fixed languages, both read at
// compile time: missing translations, extra entries and mismatched placeholders all fail the build.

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
            other => return Err(format!("{source}: {key} should be a string, found {other}")),
        }
    }
    Ok(())
}

fn parse(source: &str, text: &str) -> Result<Entries, String> {
    let table: toml::Table = text.parse().map_err(|e| format!("{source} is malformed: {e}"))?;
    let mut out = Entries::new();
    flatten(source, "", &table, &mut out)?;
    Ok(out)
}

/// `menu.open_file` → `MenuOpenFile`.
fn variant_name(key: &str) -> String {
    key.split(['.', '_'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            c.next().map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + c.as_str())
        })
        .collect()
}

/// Placeholders of the form `{name}`, sorted and without duplicates.
fn placeholders(s: &str) -> Vec<&str> {
    let mut out: Vec<&str> = s.split('{').skip(1).filter_map(|p| p.split_once('}').map(|(n, _)| n)).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Returns the generated code; if the two languages don't match, the error lists every problem.
fn render(zh: &str, en: &str) -> Result<String, String> {
    let zh = parse("zh.toml", zh)?;
    let en = parse("en.toml", en)?;

    let mut problems = Vec::new();
    let mut names: BTreeMap<String, &str> = BTreeMap::new();
    for (key, text) in &zh {
        match en.get(key) {
            None => problems.push(format!("missing in en.toml: {key}")),
            Some(t) if placeholders(t) != placeholders(text) => {
                problems.push(format!("{key}: the placeholders differ between the languages"));
            }
            Some(_) => {}
        }
        if let Some(old) = names.insert(variant_name(key), key) {
            problems.push(format!("{old} and {key} give the same name"));
        }
    }
    problems.extend(en.keys().filter(|k| !zh.contains_key(*k)).map(|k| format!("missing in zh.toml: {k}")));
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }

    let mut code = String::from(
        "/// The IDs of all interface text, generated from the files in `lang`.\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n#[repr(u16)]\npub enum Msg {\n",
    );
    for (key, text) in &en {
        let _ = writeln!(code, "    /// `{key}`: `{}`\n    {},", text.replace('\n', " "), variant_name(key));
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
