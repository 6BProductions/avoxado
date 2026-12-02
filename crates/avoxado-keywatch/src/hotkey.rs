// SPDX-License-Identifier: AGPL-3.0-or-later
//! Platform-neutral parsing of toggle shortcuts such as `Ctrl+Alt+D`.
//!
//! Linux desktops take the shortcut in their own syntax and then run
//! `avoxado toggle`, so this vocabulary only feeds the in-process
//! registrations on Windows and macOS. It lives outside the per-OS modules
//! so its rules are unit-tested on every build host.

use crate::{Error, Result};

/// The modifier keys a shortcut combines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// Ctrl (Control on macOS).
    pub ctrl: bool,
    /// Alt (Option on macOS).
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// Windows key (Command on macOS).
    pub meta: bool,
}

impl Modifiers {
    /// Whether Ctrl, Alt or Win/Command is held. Shift is excluded on
    /// purpose: a global shortcut has to stay clear of ordinary typing.
    fn has_command_modifier(&self) -> bool {
        self.ctrl || self.alt || self.meta
    }
}

/// The key pressed alongside [`Modifiers`].
///
/// Letters, digits and function keys are stored as zero-based indices so the
/// per-OS modules map them through plain lookup tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// F1 through F12, as a 1-based number.
    Function(u8),
    /// A through Z, as `0..26`.
    Letter(u8),
    /// 0 through 9, as `0..10`.
    Digit(u8),
    Space,
    Tab,
    Enter,
    Backspace,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    /// The key left of the 1 key.
    Backquote,
    Minus,
    Equal,
}

/// A parsed global toggle shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotKey {
    /// Held modifiers.
    pub modifiers: Modifiers,
    /// The main key.
    pub key: Key,
}

/// Highest function key the vocabulary knows.
pub(crate) const MAX_FUNCTION_KEY: u8 = 12;

const FUNCTIONS: [&str; 12] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
];
const LETTERS: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];
const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];

impl Key {
    /// Function-key number, when this key is one.
    pub fn function(self) -> Option<u8> {
        match self {
            Self::Function(number) if (1..=MAX_FUNCTION_KEY).contains(&number) => Some(number),
            _ => None,
        }
    }

    /// Position in the alphabet (`A` is 0), when this key is a letter.
    pub fn letter(self) -> Option<u8> {
        match self {
            Self::Letter(index) if usize::from(index) < LETTERS.len() => Some(index),
            _ => None,
        }
    }

    /// Digit value, when this key is a digit key.
    pub fn digit(self) -> Option<u8> {
        match self {
            Self::Digit(value) if usize::from(value) < DIGITS.len() => Some(value),
            _ => None,
        }
    }
}

impl HotKey {
    /// Parse user or config text. Tokens are separated by `+`, names are
    /// case-insensitive, and every accepted spelling has one canonical form
    /// ([`HotKey::canonical`]) so the config never keeps what was typed.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::InvalidShortcut(
                "Choose a toggle key first.".to_owned(),
            ));
        }
        let mut names: Vec<&str> = text.split('+').map(str::trim).collect();
        // The last token is the key; everything before it modifies it.
        let key = parse_key(names.pop().unwrap_or_default())?;
        let mut modifiers = Modifiers::default();
        for name in names {
            apply_modifier(&mut modifiers, name)?;
        }
        // Registering a bare letter, digit or symbol would swallow it in
        // every application, so those keys require a command modifier.
        if key.function().is_none() && !modifiers.has_command_modifier() {
            return Err(Error::InvalidShortcut(
                "Add Ctrl, Alt or Win (Command) to this key, or use a function key such as F5."
                    .to_owned(),
            ));
        }
        Ok(Self { modifiers, key })
    }

    /// The stored spelling of this shortcut (`Ctrl+Alt+D`).
    pub fn canonical(&self) -> String {
        self.render("+", false)
    }

    /// The human-facing spelling with platform words for the modifiers:
    /// `Ctrl + Alt + D`, or `Control + Option + D` on macOS.
    pub fn label(&self, mac: bool) -> String {
        self.render(" + ", mac)
    }

    fn render(&self, separator: &str, mac: bool) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        let modifiers = &self.modifiers;
        if modifiers.ctrl {
            parts.push(if mac { "Control" } else { "Ctrl" });
        }
        if modifiers.alt {
            parts.push(if mac { "Option" } else { "Alt" });
        }
        if modifiers.shift {
            parts.push("Shift");
        }
        if modifiers.meta {
            parts.push(if mac { "Command" } else { "Win" });
        }
        if let Some(name) = key_name(self.key) {
            parts.push(name);
        }
        parts.join(separator)
    }
}

/// The display name of a key, or `None` for an out-of-range index.
pub(crate) fn key_name(key: Key) -> Option<&'static str> {
    let name = match key {
        Key::Function(_) => FUNCTIONS.get(usize::from(key.function()?.checked_sub(1)?))?,
        Key::Letter(_) => LETTERS.get(usize::from(key.letter()?))?,
        Key::Digit(_) => DIGITS.get(usize::from(key.digit()?))?,
        Key::Space => "Space",
        Key::Tab => "Tab",
        Key::Enter => "Enter",
        Key::Backspace => "Backspace",
        Key::Insert => "Insert",
        Key::Delete => "Delete",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "Page Up",
        Key::PageDown => "Page Down",
        Key::Left => "Left",
        Key::Right => "Right",
        Key::Up => "Up",
        Key::Down => "Down",
        Key::Backquote => "`",
        Key::Minus => "-",
        Key::Equal => "=",
    };
    Some(name)
}

/// Recognize one modifier name; anything else is reported as unknown.
fn apply_modifier(modifiers: &mut Modifiers, name: &str) -> Result<()> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => modifiers.ctrl = true,
        "alt" | "option" | "opt" => modifiers.alt = true,
        "shift" => modifiers.shift = true,
        "win" | "meta" | "cmd" | "command" | "super" => modifiers.meta = true,
        other => {
            return Err(Error::InvalidShortcut(format!(
                "`{other}` is not a modifier. Use Ctrl, Alt, Shift or Win (Command)."
            )));
        }
    }
    Ok(())
}

/// Recognize the main key of a shortcut; names are case-insensitive.
fn parse_key(name: &str) -> Result<Key> {
    let name = name.to_ascii_lowercase();
    if let Some(number) = name
        .strip_prefix('f')
        .and_then(|rest| rest.parse::<u8>().ok())
        .filter(|number| (1..=MAX_FUNCTION_KEY).contains(number))
    {
        return Ok(Key::Function(number));
    }
    let key = match name.as_bytes() {
        [character @ b'a'..=b'z'] => Key::Letter(character - b'a'),
        [character @ b'0'..=b'9'] => Key::Digit(character - b'0'),
        _ => match name.as_str() {
            "space" => Key::Space,
            "tab" => Key::Tab,
            "enter" | "return" => Key::Enter,
            "backspace" => Key::Backspace,
            "insert" | "ins" => Key::Insert,
            "delete" | "del" => Key::Delete,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" | "page up" | "pgup" | "prior" => Key::PageUp,
            "pagedown" | "page down" | "pgdn" => Key::PageDown,
            "left" | "arrowleft" => Key::Left,
            "right" | "arrowright" => Key::Right,
            "up" | "arrowup" => Key::Up,
            "down" | "arrowdown" => Key::Down,
            "backquote" | "grave" | "`" => Key::Backquote,
            "minus" | "-" => Key::Minus,
            "equal" | "=" => Key::Equal,
            "ctrl" | "control" | "alt" | "option" | "opt" | "shift" | "win" | "meta" | "cmd"
            | "command" | "super" => {
                return Err(Error::InvalidShortcut(
                    "End the shortcut with a key, for example Ctrl+Alt+D.".to_owned(),
                ));
            }
            other => {
                return Err(Error::InvalidShortcut(format!(
                    "`{other}` is not a known key. Use F1 to F12, a letter, a digit, or a named \
                     key such as Space or Insert."
                )));
            }
        },
    };
    Ok(key)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn function_keys_stand_alone_and_keep_their_name() {
        for name in ["F9", "f9", " F9 "] {
            let hotkey = HotKey::parse(name).unwrap();
            assert_eq!(hotkey.key, Key::Function(9));
            assert_eq!(hotkey.modifiers, Modifiers::default());
            assert_eq!(hotkey.canonical(), "F9");
            assert_eq!(hotkey.label(false), "F9");
        }
    }

    #[test]
    fn modifiers_come_first_in_a_fixed_order() {
        let hotkey = HotKey::parse("shift + win + alt + control + d").unwrap();
        assert_eq!(
            hotkey.modifiers,
            Modifiers {
                ctrl: true,
                alt: true,
                shift: true,
                meta: true
            }
        );
        assert_eq!(hotkey.key, Key::Letter(3));
        assert_eq!(hotkey.canonical(), "Ctrl+Alt+Shift+Win+D");
        assert_eq!(hotkey.label(false), "Ctrl + Alt + Shift + Win + D");
        assert_eq!(hotkey.label(true), "Control + Option + Shift + Command + D");
    }

    #[test]
    fn mac_words_and_aliases_resolve_to_the_same_shortcut() {
        assert_eq!(
            HotKey::parse("Command+Option+Space").unwrap(),
            HotKey::parse("Win+Alt+Space").unwrap()
        );
        assert_eq!(
            HotKey::parse("Ctrl+PgUp").unwrap().key,
            HotKey::parse("Control+Page Up").unwrap().key
        );
        assert_eq!(HotKey::parse("Alt+Return").unwrap().key, Key::Enter);
    }

    #[test]
    fn letters_digits_and_symbols_need_a_command_modifier() {
        for name in ["D", "5", "Space", "Minus"] {
            assert!(HotKey::parse(name).is_err(), "{name} alone must be refused");
            assert!(
                HotKey::parse(&format!("Shift+{name}")).is_err(),
                "Shift+{name} must be refused"
            );
        }
        assert!(HotKey::parse("Shift+F9").is_ok());
        assert!(HotKey::parse("Ctrl+D").is_ok());
        assert!(HotKey::parse("Alt+Space").is_ok());
        assert!(HotKey::parse("Win+`").is_ok());
    }

    #[test]
    fn malformed_shortcuts_are_refused_with_the_reason() {
        let error = |text: &str| HotKey::parse(text).unwrap_err().to_string();
        assert!(error("").contains("Choose a toggle key"));
        assert!(error("Ctrl+Alt").contains("End the shortcut with a key"));
        assert!(error("D+Ctrl").contains("End the shortcut with a key"));
        assert!(error("Ctrl+Bogus+D").contains("is not a modifier"));
        assert!(error("Ctrl+Xyz").contains("is not a known key"));
        assert!(error("Ctrl+").contains("is not a known key"));
        // Only F1 through F12 are known; higher ones are real keys on rare keyboards only.
        assert!(error("F13").contains("is not a known key"));
    }

    #[test]
    fn out_of_range_indices_render_nothing_rather_than_panicking() {
        assert!(key_name(Key::Function(0)).is_none());
        assert!(key_name(Key::Function(13)).is_none());
        assert!(key_name(Key::Letter(26)).is_none());
        assert!(key_name(Key::Digit(10)).is_none());
        assert!(Key::Function(0).function().is_none());
        assert!(Key::Letter(26).letter().is_none());
        assert!(Key::Digit(10).digit().is_none());
    }
}
