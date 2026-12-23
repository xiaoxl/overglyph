//! 参考文献换了以后，`.aux` 里的 `\bibcite` 会是什么。

use std::collections::BTreeMap;

use crate::numbers::braced;

/// `.bbl` 里的一条：方括号里的和名字。
type Item = (Option<String>, String);

fn items(bbl: &str) -> Option<Vec<Item>> {
    let mut found = vec![];
    let mut rest = bbl;
    while let Some(at) = rest.find("\\bibitem") {
        rest = rest[at + "\\bibitem".len()..].trim_start_matches(['%', '\n', '\r', ' ']);
        let mut label = None;
        if rest.starts_with('[') {
            let (mut deep, mut end) = (0, None);
            for (at, c) in rest.char_indices() {
                match c {
                    '{' => deep += 1,
                    '}' => deep -= 1,
                    ']' if deep == 0 => {
                        end = Some(at);
                        break;
                    }
                    _ => {}
                }
            }
            let words = rest[1..end?].replace("%\n", "");
            label = Some(words.split_ascii_whitespace().collect::<Vec<_>>().join(" "));
            rest = rest[end? + 1..].trim_start_matches(['%', '\n', '\r', ' ']);
        }
        let (key, after) = braced(rest)?;
        found.push((label, key.to_owned()));
        rest = after;
    }
    Some(found)
}

/// 第 `n` 条写成什么。
type Way = fn(usize, Option<&str>) -> Option<String>;

fn numbered(n: usize, label: Option<&str>) -> Option<String> {
    label.is_none().then(|| n.to_string())
}

fn labelled(_: usize, label: Option<&str>) -> Option<String> {
    label.map(str::to_owned)
}

/// `natbib`：`名字(年份)全部的名字`。
fn natbib(n: usize, label: Option<&str>) -> Option<String> {
    let (name, rest) = label?.split_once('(')?;
    let (year, all) = rest.split_once(')')?;
    Some(format!("{{{n}}}{{{year}}}{{{{{name}}}}}{{{{{all}}}}}"))
}

/// 参考文献从 `old` 变成 `new`，`known` 是照着旧的排出来的。旧的有一条对不上就不猜。
pub(crate) fn follow(old: &str, new: &str, known: &BTreeMap<String, String>) -> Option<BTreeMap<String, String>> {
    let read = |bbl: &str, way: Way| -> Option<BTreeMap<String, String>> {
        let items = items(bbl)?;
        items.iter().enumerate().map(|(at, (label, key))| Some((key.clone(), way(at + 1, label.as_deref())?))).collect()
    };
    let way = [numbered as Way, labelled, natbib].into_iter().find(|way| read(old, *way).as_ref() == Some(known))?;
    read(new, way).filter(|_| !known.is_empty())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::follow;

    #[test]
    fn citations_follow_the_bibliography() {
        let known = |list: &[(&str, &str)]| -> BTreeMap<String, String> {
            list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        let plain = "\\begin{thebibliography}{1}\n\n\\bibitem{b}\nB.\n";
        let more = "\\bibitem{a}\nA.\n\\bibitem{b}\nB.\n";
        assert_eq!(follow(plain, more, &known(&[("b", "1")])), Some(known(&[("a", "1"), ("b", "2")])));
        assert_eq!(follow(plain, more, &known(&[("b", "7")])), None);
        let old = "\\bibitem[Knuth(1984)]{k}\nK.";
        let new = "\\bibitem[{A} et~al.(1994)A, B,\n  and C]{l}\nL.\\bibitem[Knuth(1984)]{k}\nK.";
        let expected = known(&[("l", "{1}{1994}{{{A} et~al.}}{{A, B, and C}}"), ("k", "{2}{1984}{{Knuth}}{{}}")]);
        assert_eq!(follow(old, new, &known(&[("k", "{1}{1984}{{Knuth}}{{}}")])), Some(expected));
        assert_eq!(follow("\\bibitem[Knu84]{k}", "", &known(&[("k", "Knu84")])), Some(known(&[])));
    }
}
