//! `hyperref` bookmarks: computes the `.out` in advance.
//!
//! Each line is `\BOOKMARK [level][-]{destination}{title}{parent destination}% index`, with the title written as UTF-16
//! in octal.

use crate::numbers::braced;
use crate::scan::{Heading, LEVELS};

/// How a title is written in the bookmarks. Titles with commands, math or ligatures are not handled.
fn encode(title: &str) -> Option<String> {
    let odd = title.contains(['\\', '{', '}', '$', '~', '#', '%', '^', '_', '&', '"', '`', '\n']);
    if odd || title != title.trim() || ["--", "''", "  "].iter().any(|two| title.contains(two)) {
        return None;
    }
    let mut out = String::new();
    for unit in title.encode_utf16() {
        match u8::try_from(unit).ok().map(char::from).filter(|c| c.is_ascii_graphic() && !"()".contains(*c)) {
            Some(c) => out += &format!("\\000{c}"),
            None => out += &format!("\\{:03o}\\{:03o}", unit >> 8, unit & 255),
        }
    }
    Some(out)
}

const START: &str = "\\376\\377";

struct Row<'a> {
    /// The level and whether it is expanded, copied as is.
    open: &'a str,
    title: &'a str,
}

fn place(heading: &Heading) -> String {
    format!("{}.{}", LEVELS[heading.level], heading.number.join("."))
}

/// Which one is the parent.
fn parent(headings: &[Heading], at: usize) -> String {
    headings[..at].iter().rev().find(|other| other.level < headings[at].level).map(place).unwrap_or_default()
}

/// The `.out` after the headings in the source change from `old` to `new`. Every old line must match an old heading,
/// otherwise nothing is computed.
pub(crate) fn follow(text: &str, old: &[Heading], new: &[Heading]) -> Option<String> {
    let mut rows = vec![];
    for line in text.lines() {
        let rest = line.strip_prefix("\\BOOKMARK ")?;
        let (open, rest) = rest.split_at(rest.find('{')?);
        let (to, rest) = braced(rest)?;
        let (title, rest) = braced(rest)?;
        let (above, rest) = braced(rest)?;
        rows.push((Row { open, title: title.strip_prefix(START)? }, to, above, rest));
    }
    let level = |open: &str| open.strip_prefix('[')?.split_once(']')?.0.parse::<i32>().ok();
    let levels: Vec<_> = rows.iter().map(|(row, ..)| level(row.open)).collect::<Option<_>>()?;
    let deepest = levels.iter().max()?;
    // LEVELS starts at part, which is -1 or 0 in bookmarks; chapter is 0, section is 1
    let depth = |heading: &Heading| if heading.level == 0 { -1 } else { heading.level as i32 - 1 };
    let shown = |all: &[Heading]| -> Vec<Heading> { all.iter().filter(|h| depth(h) <= *deepest).cloned().collect() };
    let (old, new) = (shown(old), shown(new));
    if old == new || old.len() != rows.len() {
        return None;
    }
    let fits = |at: usize| {
        let (_, to, above, rest) = &rows[at];
        *to == place(&old[at])
            && levels[at] == depth(&old[at])
            && *above == parent(&old, at)
            && *rest == format!("% {}", at + 1)
    };
    if !(0..old.len()).all(fits) {
        return None;
    }
    // Titles may be preceded by their number
    let number =
        |heading: &Heading| encode(&format!("{} x", heading.number.join("."))).map(|s| s[..s.len() - 5].to_owned());
    let numbered = [false, true].into_iter().find(|numbered| {
        let mut plain =
            old.iter().zip(&rows).filter_map(|(heading, (row, ..))| Some((heading, row, encode(&heading.title)?)));
        plain.all(|(heading, row, title)| {
            let before = if *numbered { number(heading).unwrap_or_default() } else { String::new() };
            row.title == before + &title
        })
    })?;
    let mut out = String::new();
    let mut from = 0;
    for (at, heading) in new.iter().enumerate() {
        let same = |other: &Heading| (other.level, &other.title) == (heading.level, &heading.title);
        let title = match (from..old.len()).find(|&at| same(&old[at])) {
            Some(was) => {
                from = was + 1;
                let title = rows[was].0.title;
                if numbered { title.strip_prefix(&number(&old[was])?)? } else { title }.to_owned()
            }
            None => encode(&heading.title)?,
        };
        let open = rows.iter().zip(&levels).find(|(_, level)| **level == depth(heading))?.0.0.open;
        let before = if numbered { number(heading)? } else { String::new() };
        let (to, above) = (place(heading), parent(&new, at));
        out += &format!("\\BOOKMARK {open}{{{to}}}{{{START}{before}{title}}}{{{above}}}% {}\n", at + 1);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::follow;
    use crate::scan::Heading;

    fn heading(level: usize, title: &str, number: &[&str]) -> Heading {
        Heading { level, title: title.to_owned(), number: number.iter().map(|n| (*n).to_owned()).collect() }
    }

    #[test]
    fn bookmarks_follow_the_source() {
        let (one, sub) = (heading(2, "Aé (b)", &["1"]), heading(3, "$x$", &["1", "1"]));
        let text = "\\BOOKMARK [1][-]{section.1}{\\376\\377\\000A\\000\\351\\000\\040\\000\\050\\000b\\000\\051}{}% 1\n\
            \\BOOKMARK [2][-]{subsection.1.1}{\\376\\377\\000x}{section.1}% 2\n";
        let old = [one.clone(), sub.clone()];
        let new = [heading(2, "N中", &["1"]), heading(2, "Aé (b)", &["2"]), heading(3, "$x$", &["2", "1"])];
        let expected = "\\BOOKMARK [1][-]{section.1}{\\376\\377\\000N\\116\\055}{}% 1\n\
            \\BOOKMARK [1][-]{section.2}{\\376\\377\\000A\\000\\351\\000\\040\\000\\050\\000b\\000\\051}{}% 2\n\
            \\BOOKMARK [2][-]{subsection.2.1}{\\376\\377\\000x}{section.2}% 3\n";
        assert_eq!(follow(text, &old, &new).as_deref(), Some(expected));
        // bookmarksnumbered
        let numbered = text.replace("377\\000A", "377\\0001\\000\\040\\000A");
        let numbered = numbered.replace("377\\000x", "377\\0001\\000.\\0001\\000\\040\\000x");
        let out = follow(&numbered, &old, &new).unwrap();
        assert!(
            out.contains("377\\0001\\000\\040\\000N") && out.contains("377\\0002\\000.\\0001\\000\\040\\000x"),
            "{out}"
        );
        assert_eq!(follow(text, &old, &[heading(2, "$y$", &["1"])]), None, "不知道怎么写");
        assert_eq!(follow(text, &[one], &new), None, "本来就对不上");
    }
}
