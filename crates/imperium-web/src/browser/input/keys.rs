//! The key table: keys by name, the characters of a US keyboard, chords of modifiers and a key,
//! and the keys typing a text presses.

use super::{ALT, CTRL, MAX_CHORDS, META, SHIFT};
use crate::browser::escaped;

/// One key as the browser's key events describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Key {
    /// The `KeyboardEvent.key`.
    pub(super) key: String,
    /// The `KeyboardEvent.code`.
    pub(super) code: String,
    /// The Windows virtual key code.
    pub(super) virtual_key: u32,
    /// What the key types, when pressed without ctrl, alt or meta.
    pub(super) text: String,
    /// The key needs shift held to be this character (an uppercase letter, `!`).
    pub(super) shifted: bool,
}

impl Key {
    fn named(key: &str, code: &str, virtual_key: u32, text: &str) -> Key {
        Key {
            key: key.into(),
            code: code.into(),
            virtual_key,
            text: text.into(),
            shifted: false,
        }
    }
}

/// The keys by name, as `KeyboardEvent.key` spells them, with the other names people use.
fn named_key(name: &str) -> Option<Key> {
    let folded = name.to_ascii_lowercase();
    let key = match folded.as_str() {
        "enter" | "return" => Key::named("Enter", "Enter", 13, "\r"),
        "tab" => Key::named("Tab", "Tab", 9, ""),
        "backspace" => Key::named("Backspace", "Backspace", 8, ""),
        "delete" | "del" => Key::named("Delete", "Delete", 46, ""),
        "escape" | "esc" => Key::named("Escape", "Escape", 27, ""),
        "space" | "spacebar" => Key::named(" ", "Space", 32, " "),
        "insert" => Key::named("Insert", "Insert", 45, ""),
        "arrowup" | "up" => Key::named("ArrowUp", "ArrowUp", 38, ""),
        "arrowdown" | "down" => Key::named("ArrowDown", "ArrowDown", 40, ""),
        "arrowleft" | "left" => Key::named("ArrowLeft", "ArrowLeft", 37, ""),
        "arrowright" | "right" => Key::named("ArrowRight", "ArrowRight", 39, ""),
        "home" => Key::named("Home", "Home", 36, ""),
        "end" => Key::named("End", "End", 35, ""),
        "pageup" => Key::named("PageUp", "PageUp", 33, ""),
        "pagedown" => Key::named("PageDown", "PageDown", 34, ""),
        "plus" => Key {
            shifted: true,
            ..Key::named("+", "Equal", 187, "+")
        },
        _ => {
            let digits = folded.strip_prefix('f')?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let number = digits.parse::<u32>().ok()?;
            if !(1..=12).contains(&number) {
                return None;
            }
            let name = format!("F{number}");
            return Some(Key::named(&name, &name, 111 + number, ""));
        }
    };
    Some(key)
}

/// The punctuation of a US keyboard: the character, its key's code and virtual key, and the
/// character with shift held.
const PUNCTUATION: [(char, char, &str, u32); 11] = [
    ('`', '~', "Backquote", 192),
    ('-', '_', "Minus", 189),
    ('=', '+', "Equal", 187),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    ('\\', '|', "Backslash", 220),
    (';', ':', "Semicolon", 186),
    ('\'', '"', "Quote", 222),
    (',', '<', "Comma", 188),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
];

/// The digits' shifted characters on a US keyboard.
const SHIFTED_DIGITS: [char; 10] = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];

/// The key that types `c`, for the characters of a US keyboard.
pub(super) fn char_key(c: char) -> Option<Key> {
    let text = c.to_string();
    let key = |code: String, virtual_key: u32, shifted: bool| Key {
        key: text.clone(),
        code,
        virtual_key,
        text: text.clone(),
        shifted,
    };
    if c.is_ascii_alphabetic() {
        let upper = c.to_ascii_uppercase();
        return Some(key(
            format!("Key{upper}"),
            u32::from(upper),
            c.is_ascii_uppercase(),
        ));
    }
    if let Some(digit) = c.to_digit(10).filter(|_| c.is_ascii_digit()) {
        return Some(key(format!("Digit{digit}"), 0x30 + digit, false));
    }
    if let Some(digit) = SHIFTED_DIGITS.iter().position(|shifted| *shifted == c) {
        return Some(key(format!("Digit{digit}"), 0x30 + digit as u32, true));
    }
    if c == ' ' {
        return named_key("space");
    }
    PUNCTUATION
        .iter()
        .find_map(|(plain, shifted, code, virtual_key)| {
            (c == *plain || c == *shifted).then(|| key((*code).into(), *virtual_key, c == *shifted))
        })
}

/// One key pressed with modifiers held, as `ctrl+shift+Tab` or `Enter` writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chord {
    pub(super) modifiers: u32,
    pub(super) key: Key,
}

impl Chord {
    pub(in crate::browser) fn name(&self) -> &str {
        &self.key.key
    }

    /// Whether pressing it puts characters, or the clipboard, into the focused field.
    pub(in crate::browser) fn writes(&self) -> bool {
        let name = self.name();
        let shortcut = self.modifiers & (CTRL | ALT | META) != 0;
        let paste = (name.eq_ignore_ascii_case("v") && self.modifiers & (CTRL | META) != 0)
            || (name == "Insert" && self.modifiers & SHIFT != 0);
        paste || (!shortcut && !self.key.text.is_empty() && !matches!(name, "Enter" | "Tab"))
    }
}

/// The modifier a name stands for, with the key events that press it.
fn modifier(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(CTRL),
        "alt" | "option" => Some(ALT),
        "shift" => Some(SHIFT),
        "meta" | "cmd" | "command" | "win" | "super" => Some(META),
        _ => None,
    }
}

/// The key events for pressing a modifier itself: its `key`, `code` and virtual key.
pub(super) fn modifier_key(bit: u32) -> (&'static str, &'static str, u32) {
    match bit {
        CTRL => ("Control", "ControlLeft", 17),
        ALT => ("Alt", "AltLeft", 18),
        SHIFT => ("Shift", "ShiftLeft", 16),
        _ => ("Meta", "MetaLeft", 91),
    }
}

impl Chord {
    /// `ctrl+a`, `Shift+Tab`, `Enter`, `F5`, `a`, `+`: modifiers (ctrl, alt, shift, meta) then
    /// one key, joined by `+`. A letter is lowercase unless shift is held (or it is written
    /// uppercase on its own).
    pub(crate) fn parse(text: &str) -> Result<Chord, String> {
        let bad = || {
            format!(
                "{:?} is not a key chord; write keys like Enter, Tab, ArrowDown, F5, a, or \
                 chords like ctrl+a and shift+Tab",
                escaped(&text.chars().take(40).collect::<String>())
            )
        };
        let (held, last) = match text.rfind('+') {
            // A lone `+`, or one after a `+` (`ctrl++`), is the plus key.
            Some(at) if text[at + 1..].is_empty() => match text[..at].strip_suffix('+') {
                Some(head) => (head, "+"),
                None if at == 0 => ("", "+"),
                None => return Err(bad()),
            },
            Some(at) => (&text[..at], &text[at + 1..]),
            None => ("", text),
        };
        let mut modifiers = 0;
        for name in held.split('+').filter(|name| !name.is_empty()) {
            modifiers |= modifier(name).ok_or_else(bad)?;
        }
        if modifiers == 0 && !held.is_empty() {
            return Err(bad());
        }
        let mut chars = last.chars();
        let key = match (chars.next(), chars.next()) {
            (Some(c), None) => {
                let mut key = char_key(c).ok_or_else(bad)?;
                if c.is_ascii_alphabetic() && modifiers & SHIFT != 0 {
                    key = char_key(c.to_ascii_uppercase()).ok_or_else(bad)?;
                } else if c.is_ascii_alphabetic() && modifiers & (CTRL | ALT | META) != 0 {
                    // `ctrl+A` means ctrl+a.
                    key = char_key(c.to_ascii_lowercase()).ok_or_else(bad)?;
                } else if key.shifted {
                    // An uppercase letter or a symbol on its own is typed with shift.
                    modifiers |= SHIFT;
                }
                key
            }
            (Some(_), Some(_)) => named_key(last).ok_or_else(bad)?,
            _ => return Err(bad()),
        };
        Ok(Chord { modifiers, key })
    }

    /// Chords separated by spaces: `ctrl+a Delete`.
    pub(crate) fn parse_all(text: &str) -> Result<Vec<Chord>, String> {
        let chords = text
            .split_whitespace()
            .map(Chord::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if chords.is_empty() {
            return Err("keys is empty: name the keys to press, like Enter or ctrl+a".into());
        }
        if chords.len() > MAX_CHORDS {
            return Err(format!("press at most {MAX_CHORDS} chords in one call"));
        }
        Ok(chords)
    }
}

/// The names of the modifiers, in the order a chord's label gives them.
const MODIFIER_NAMES: [(u32, &str); 4] = [
    (CTRL, "ctrl"),
    (ALT, "alt"),
    (SHIFT, "shift"),
    (META, "meta"),
];

impl Chord {
    /// The chord as an approval names it, whatever way it was written: `ctrl+a`, `shift+Tab`,
    /// `Enter`, `Space`, `A` (shift is implied by a shifted character on its own).
    pub(crate) fn label(&self) -> String {
        let implied = if self.key.shifted { SHIFT } else { 0 };
        let mut parts: Vec<&str> = MODIFIER_NAMES
            .iter()
            .filter(|(bit, _)| self.modifiers & bit != 0 && bit & implied == 0)
            .map(|(_, name)| *name)
            .collect();
        let key = match self.key.key.as_str() {
            " " => "Space",
            key => key,
        };
        parts.push(key);
        parts.join("+")
    }
}

/// One step of typing a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stroke {
    /// A key that types a character.
    Key(Chord),
    /// Enter, for a line break (`\n`, `\r` or `\r\n`).
    Enter,
    /// Tab, for a tab character.
    Tab,
    /// A character the keyboard has no key for, inserted as text.
    Insert(char),
}

/// The steps typing `text` takes. Both what is typed and what its approval says come from
/// here, so a line break in the text (which presses Enter, and can submit a form) is never
/// typed without being shown.
pub(crate) fn strokes(text: &str) -> Vec<Stroke> {
    let mut steps = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        steps.push(match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                Stroke::Enter
            }
            '\n' => Stroke::Enter,
            '\t' => Stroke::Tab,
            _ => match char_key(c) {
                Some(key) => Stroke::Key(Chord {
                    modifiers: if key.shifted { SHIFT } else { 0 },
                    key,
                }),
                None => Stroke::Insert(c),
            },
        });
    }
    steps
}

/// The chord that presses the named key `name` alone (one the key table has).
pub(super) fn plain(name: &str) -> Chord {
    Chord {
        modifiers: 0,
        key: named_key(name).unwrap_or_else(|| unreachable!("{name} is in the key table")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn keys_chords_and_characters_have_one_table() {
        let enter = chord("Enter");
        assert_eq!(
            (
                enter.key.key.as_str(),
                enter.key.virtual_key,
                enter.key.text.as_str()
            ),
            ("Enter", 13, "\r")
        );
        // The names the pane has always sent still work, whatever their case.
        for name in [
            "Tab",
            "Backspace",
            "Delete",
            "Escape",
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "arrowdown",
            "F1",
            "F12",
        ] {
            assert!(Chord::parse(name).is_ok(), "{name}");
        }
        for name in [
            "F13",
            "F0",
            "Nope",
            "",
            "ctrl+",
            "ctrl+shift",
            "foo+a",
            "ctrl+Nope",
        ] {
            assert!(Chord::parse(name).is_err(), "{name:?}");
        }
        let select_all = chord("Ctrl+A");
        assert_eq!(select_all.modifiers, CTRL);
        assert_eq!(select_all.key.key, "a");
        let shift_tab = chord("shift+Tab");
        assert_eq!(
            (shift_tab.modifiers, shift_tab.key.key.as_str()),
            (SHIFT, "Tab")
        );
        let shift_a = chord("shift+a");
        assert_eq!((shift_a.modifiers, shift_a.key.key.as_str()), (SHIFT, "A"));
        let capital = chord("A");
        assert_eq!((capital.modifiers, capital.key.key.as_str()), (SHIFT, "A"));
        let plain = chord("a");
        assert_eq!((plain.modifiers, plain.key.text.as_str()), (0, "a"));
        let plus = chord("ctrl++");
        assert_eq!((plus.modifiers & CTRL, plus.key.key.as_str()), (CTRL, "+"));
        assert_eq!(chord("+").key.key, "+");
        let many = Chord::parse_all("ctrl+a Delete  Enter").unwrap();
        assert_eq!(many.len(), 3);
        assert!(Chord::parse_all("   ").is_err());
        assert!(Chord::parse_all(&"a ".repeat(MAX_CHORDS + 1)).is_err());
    }

    #[test]
    fn every_typeable_ascii_character_has_a_key() {
        for c in (0x20u8..0x7f).map(char::from) {
            let key = char_key(c).unwrap_or_else(|| panic!("no key for {c:?}"));
            assert_eq!(key.text, c.to_string());
            assert!(key.virtual_key > 0, "{c:?}");
        }
        assert_eq!(
            char_key('!').map(|key| (key.code, key.shifted)),
            Some(("Digit1".into(), true))
        );
        assert!(char_key('é').is_none());
    }

    #[test]
    fn a_chord_is_named_the_same_way_however_it_was_written() {
        for (written, label) in [
            ("Control+Shift+tab", "ctrl+shift+Tab"),
            ("ctrl+ctrl+ctrl+a", "ctrl+a"),
            ("A", "A"),
            ("shift+a", "A"),
            ("space", "Space"),
            ("cmd+Enter", "meta+Enter"),
            ("ctrl++", "ctrl++"),
        ] {
            assert_eq!(chord(written).label(), label, "{written}");
        }
    }

    #[test]
    fn typing_a_line_break_presses_enter_and_a_tab_presses_tab() {
        let shown: Vec<String> = strokes("a\nb\r\nc\rd\te\u{e9}")
            .iter()
            .map(|step| match step {
                Stroke::Key(chord) => chord.label(),
                Stroke::Enter => "<Enter>".into(),
                Stroke::Tab => "<Tab>".into(),
                Stroke::Insert(c) => format!("<insert {c}>"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "a",
                "<Enter>",
                "b",
                "<Enter>",
                "c",
                "<Enter>",
                "d",
                "<Tab>",
                "e",
                "<insert \u{e9}>"
            ]
        );
        assert_eq!(strokes("Hi").first(), Some(&Stroke::Key(chord("H"))));
        assert_eq!(plain("enter").key.key, "Enter");
        assert_eq!(plain("tab").key.key, "Tab");
    }
}
