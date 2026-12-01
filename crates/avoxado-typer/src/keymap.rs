// SPDX-License-Identifier: AGPL-3.0-or-later
//! ASCII → Linux key-event-code mapping (US layout).
//!
//! The codes are the public kernel uapi values from
//! `linux/input-event-codes.h` (stable ABI facts); the pairing with ASCII
//! follows the standard US QWERTY layout. Non-ASCII text goes through the
//! clipboard/paste injection path instead of pretending to be keyboardable.

/// A key press recipe: which code to send, and whether Shift must be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPress {
    /// evdev key code (kernel uapi value).
    pub code: u16,
    /// Hold Shift while tapping this key.
    pub shift: bool,
}

// Kernel uapi codes (public ABI facts).
const KEY_1: u16 = 2;
const KEY_2: u16 = 3;
const KEY_3: u16 = 4;
const KEY_4: u16 = 5;
const KEY_5: u16 = 6;
const KEY_6: u16 = 7;
const KEY_7: u16 = 8;
const KEY_8: u16 = 9;
const KEY_9: u16 = 10;
const KEY_0: u16 = 11;
const KEY_MINUS: u16 = 12;
const KEY_EQUALS: u16 = 13;
const KEY_BACKSPACE: u16 = 14;
const KEY_TAB: u16 = 15;
const KEY_COMMA: u16 = 51;
const KEY_DOT: u16 = 52;
const KEY_SLASH: u16 = 53;
const KEY_ENTER: u16 = 28;
const KEY_SPACE: u16 = 57;
pub const SPACE: u16 = 57;
const KEY_SEMICOLON: u16 = 39;
const KEY_APOSTROPHE: u16 = 40;
const KEY_GRAVE: u16 = 41;
const KEY_LEFTBRACE: u16 = 26;
const KEY_BACKSLASH: u16 = 43;
const KEY_RIGHTBRACE: u16 = 27;
const KEY_LEFTCTRL: u16 = 29;
const KEY_V: u16 = 25;
const KEY_LEFTSHIFT: u16 = 42;

/// Letter codes follow the physical QWERTY rows in the kernel uapi (NOT an
/// A–Z contiguous run): top row 16–25, home row 30–38, bottom row 44–50.
fn letter_code(c: char) -> Option<u16> {
    let lower = c.to_ascii_lowercase();
    if let Some(offset) = "qwertyuiop".find(lower) {
        return Some(16 + offset as u16);
    }
    if let Some(offset) = "asdfghjkl".find(lower) {
        return Some(30 + offset as u16);
    }
    if let Some(offset) = "zxcvbnm".find(lower) {
        return Some(44 + offset as u16);
    }
    None
}

/// Map one ASCII char to its key press (US layout), or `None`.
pub fn map_char(c: char) -> Option<KeyPress> {
    let (code, shift) = match c {
        'a'..='z' => (letter_code(c)?, false),
        'A'..='Z' => (letter_code(c)?, true),
        '1'..='9' => (KEY_1 + ((c as u16) - (b'1' as u16)), false),
        '0' => (KEY_0, false),
        ' ' => (KEY_SPACE, false),
        '-' => (KEY_MINUS, false),
        '_' => (KEY_MINUS, true),
        '=' => (KEY_EQUALS, false),
        '+' => (KEY_EQUALS, true),
        '[' => (KEY_LEFTBRACE, false),
        '{' => (KEY_LEFTBRACE, true),
        ']' => (KEY_RIGHTBRACE, false),
        '}' => (KEY_RIGHTBRACE, true),
        ';' => (KEY_SEMICOLON, false),
        ':' => (KEY_SEMICOLON, true),
        '\'' => (KEY_APOSTROPHE, false),
        '"' => (KEY_APOSTROPHE, true),
        '`' => (KEY_GRAVE, false),
        '~' => (KEY_GRAVE, true),
        '\\' => (KEY_BACKSLASH, false),
        '|' => (KEY_BACKSLASH, true),
        ',' => (KEY_COMMA, false),
        '<' => (KEY_COMMA, true),
        '.' => (KEY_DOT, false),
        '>' => (KEY_DOT, true),
        '/' => (KEY_SLASH, false),
        '?' => (KEY_SLASH, true),
        '!' => (KEY_1, true),
        '@' => (KEY_2, true),
        '#' => (KEY_3, true),
        '$' => (KEY_4, true),
        '%' => (KEY_5, true),
        '^' => (KEY_6, true),
        '&' => (KEY_7, true),
        '*' => (KEY_8, true),
        '(' => (KEY_9, true),
        ')' => (KEY_0, true),
        '\n' | '\r' => (KEY_ENTER, false),
        '\t' => (KEY_TAB, false),
        _ => return None,
    };
    Some(KeyPress { code, shift })
}

/// Codes for the modifier/control keys the typer synthesizes on its own.
pub const CTRL: u16 = KEY_LEFTCTRL;
pub const V: u16 = KEY_V;
pub const SHIFT: u16 = KEY_LEFTSHIFT;
pub const BACKSPACE: u16 = KEY_BACKSPACE;
pub const ENTER: u16 = KEY_ENTER;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn letters_map_to_qwerty_rows() {
        // 'a' = KEY_A (30); shift only for uppercase.
        assert_eq!(
            map_char('a'),
            Some(KeyPress {
                code: 30,
                shift: false
            })
        );
        // Letters are NOT contiguous: Z lives on the bottom row (44).
        assert_eq!(
            map_char('Z'),
            Some(KeyPress {
                code: 44,
                shift: true
            })
        );
        assert_eq!(map_char('q').unwrap().code, 16);
        assert_eq!(map_char('M').unwrap().code, 50);
        assert_eq!(map_char('l').unwrap().code, 38);
    }

    #[test]
    fn digits_and_shifted_symbols_map() {
        assert_eq!(map_char('1').unwrap().code, 2);
        assert_eq!(map_char('0').unwrap().code, 11);
        let at = map_char('@').unwrap();
        assert_eq!((at.code, at.shift), (3, true));
        let question = map_char('?').unwrap();
        assert_eq!((question.code, question.shift), (53, true));
    }

    #[test]
    fn punctuation_and_whitespace_map() {
        assert_eq!(map_char(' ').unwrap().code, 57);
        assert_eq!(map_char('\n').unwrap().code, 28);
        assert_eq!(map_char('.').unwrap().code, 52);
        assert_eq!(map_char(',').unwrap().code, 51);
    }

    #[test]
    fn non_ascii_is_unmapped() {
        assert_eq!(map_char('é'), None);
        assert_eq!(map_char('😀'), None);
    }
}
