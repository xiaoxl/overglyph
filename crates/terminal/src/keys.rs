//! Turns key presses into the bytes sent to the program, following xterm conventions.

/// Which modifier keys are held down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    /// Ctrl.
    pub control: bool,
    /// Alt.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
}

/// `key` is the name of the key, such as `a`, `enter` or `up`; `typed` is the text it types. `application`: the program
/// asked for the other encoding of the arrow keys. `None` means ordinary text, which arrives through the input method.
pub fn bytes(key: &str, typed: Option<&str>, mods: Mods, application: bool) -> Option<Vec<u8>> {
    let Mods { control, alt, shift } = mods;
    // Some keyboards type other characters with Ctrl+Alt (AltGr)
    if control && alt && typed.is_some_and(|typed| typed != key) {
        return None;
    }
    let escape = |text: &str| {
        let mut out = if alt { vec![0x1b] } else { vec![] };
        out.extend_from_slice(text.as_bytes());
        Some(out)
    };
    let code = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(control);
    let letter = |end: char| {
        Some(match (code, application) {
            (1, true) => format!("\x1bO{end}"),
            (1, false) => format!("\x1b[{end}"),
            _ => format!("\x1b[1;{code}{end}"),
        })
    };
    let number = |n: u8| Some(if code == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{code}~") });
    let special = match key {
        "enter" => return escape("\r"),
        "tab" if shift => return escape("\x1b[Z"),
        "tab" => return escape("\t"),
        "backspace" => return escape(if control { "\x17" } else { "\x7f" }),
        "escape" => return escape("\x1b"),
        "space" if control => return escape("\0"),
        "up" => letter('A'),
        "down" => letter('B'),
        "right" => letter('C'),
        "left" => letter('D'),
        "home" => letter('H'),
        "end" => letter('F'),
        "insert" => number(2),
        "delete" => number(3),
        "pageup" => number(5),
        "pagedown" => number(6),
        "f1" | "f2" | "f3" | "f4" => {
            let end = char::from(b'P' + key.as_bytes()[1] - b'1');
            Some(if code == 1 { format!("\x1bO{end}") } else { format!("\x1b[1;{code}{end}") })
        }
        "f5" => number(15),
        "f6" => number(17),
        "f7" => number(18),
        "f8" => number(19),
        "f9" => number(20),
        "f10" => number(21),
        "f11" => number(23),
        "f12" => number(24),
        _ => None,
    };
    if let Some(special) = special {
        return Some(special.into_bytes());
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return None };
    if control {
        let byte = match c.to_ascii_lowercase() {
            c @ 'a'..='z' => c as u8 & 0x1f,
            '@' | '2' => 0,
            '[' | '3' => 0x1b,
            '\\' | '4' => 0x1c,
            ']' | '5' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '/' | '7' => 0x1f,
            '8' => 0x7f,
            _ => return None,
        };
        let mut out = if alt { vec![0x1b] } else { vec![] };
        out.push(byte);
        return Some(out);
    }
    if alt { escape(&if shift { key.to_uppercase() } else { key.to_owned() }) } else { None }
}

/// Pastes text. `bracketed`: the program can recognize pasted text, so it won't execute it line by line.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    // Pasted text must not hide control characters
    let text = text.replace("\r\n", "\n").replace(|c: char| c.is_control() && c != '\n' && c != '\t', "");
    let text = text.replace('\n', "\r");
    if bracketed { format!("\x1b[200~{text}\x1b[201~").into_bytes() } else { text.into_bytes() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_what_terminals_expect() {
        let none = Mods::default();
        let control = Mods { control: true, ..none };
        let alt = Mods { alt: true, ..none };
        let shift = Mods { shift: true, ..none };
        for (key, mods, application, expected) in [
            ("a", none, false, None),
            ("a", shift, false, None),
            ("c", control, false, Some("\x03")),
            ("[", control, false, Some("\x1b")),
            ("space", control, false, Some("\0")),
            ("f", alt, false, Some("\x1bf")),
            ("enter", none, false, Some("\r")),
            ("enter", alt, false, Some("\x1b\r")),
            ("tab", shift, false, Some("\x1b[Z")),
            ("up", none, false, Some("\x1b[A")),
            ("up", none, true, Some("\x1bOA")),
            ("right", control, true, Some("\x1b[1;5C")),
            ("delete", none, false, Some("\x1b[3~")),
            ("f4", none, false, Some("\x1bOS")),
            ("f5", shift, false, Some("\x1b[15;2~")),
        ] {
            let found = bytes(key, None, mods, application);
            assert_eq!(found.as_deref(), expected.map(str::as_bytes), "{key} {mods:?}");
        }
        let both = Mods { control: true, alt: true, ..none };
        assert_eq!(bytes("q", Some("@"), both, false), None);
    }

    #[test]
    fn pasted_text_cannot_leave_the_brackets() {
        assert_eq!(paste("a\r\nb\x1b[201~c", true), b"\x1b[200~a\rb[201~c\x1b[201~");
        assert_eq!(paste("a\nb\tc", false), b"a\rb\tc");
    }
}
