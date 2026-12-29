//! A key as the keymap reads it, and the notation `handle_str` parses.
//!
//! Ported from nsvim `crates/editor-core/src/editor.rs` (MIT).

use serde::{Deserialize, Serialize};

/// A physical key: a typed character or a named key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyCode {
    /// A typed character, already shifted (`A`, `:`, `{`).
    Char(char),
    /// Escape.
    Esc,
    /// Return.
    Enter,
    /// Tab.
    Tab,
    /// Backspace.
    Backspace,
    /// Forward delete.
    Delete,
    /// Insert.
    Insert,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Arrow left.
    Left,
    /// Arrow right.
    Right,
    /// Function key `n`.
    F(u8),
    /// The space bar; the keymap reads it as `Char(' ')`.
    Space,
}

/// A key with its modifiers. `ctrl` is Control on every platform; `cmd` is the platform's
/// shortcut modifier (Command on macOS, Control elsewhere, so Ctrl+S on Linux has both set).
/// Vim bindings read `ctrl`; a key with `cmd` set types nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyInput {
    /// The key.
    pub code: KeyCode,
    /// Control.
    pub ctrl: bool,
    /// Option / Alt.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// The platform shortcut modifier.
    pub cmd: bool,
}

impl KeyInput {
    /// A key without modifiers.
    pub const fn plain(code: KeyCode) -> KeyInput {
        KeyInput {
            code,
            ctrl: false,
            alt: false,
            shift: false,
            cmd: false,
        }
    }

    /// A typed character.
    pub const fn ch(c: char) -> KeyInput {
        KeyInput::plain(KeyCode::Char(c))
    }

    /// Control and a character, as off macOS (`cmd` set too).
    pub const fn ctrl(c: char) -> KeyInput {
        KeyInput {
            code: KeyCode::Char(c),
            ctrl: true,
            alt: false,
            shift: false,
            cmd: true,
        }
    }

    /// Control and a character, `cmd` clear.
    pub const fn ctrl_only(c: char) -> KeyInput {
        KeyInput {
            code: KeyCode::Char(c),
            ctrl: true,
            alt: false,
            shift: false,
            cmd: false,
        }
    }

    /// The char a plain key types, or `None` for named keys and chords.
    pub fn typed(&self) -> Option<char> {
        match self.code {
            KeyCode::Char(c) if !self.ctrl && !self.cmd => Some(c),
            KeyCode::Space if !self.ctrl && !self.cmd => Some(' '),
            _ => None,
        }
    }

    /// Short text for the command line's showcmd area (`d`, `<C-r>`, `<space>`).
    pub fn show(&self) -> String {
        match self.code {
            KeyCode::Char(' ') | KeyCode::Space if !self.ctrl => "<space>".into(),
            KeyCode::Char(c) if self.ctrl => format!("^{}", c.to_ascii_uppercase()),
            KeyCode::Char(c) => c.to_string(),
            KeyCode::Esc => "<esc>".into(),
            KeyCode::Enter => "<cr>".into(),
            KeyCode::Tab => "<tab>".into(),
            _ => String::new(),
        }
    }

    /// The key with `Space` folded into `Char(' ')`.
    pub(crate) fn normalized(self) -> KeyInput {
        if self.code == KeyCode::Space {
            KeyInput {
                code: KeyCode::Char(' '),
                ..self
            }
        } else {
            self
        }
    }
}

/// Parses a key name such as `c-w`, `ctrl-r`, `s-left`, `a-up`, `esc`, `cr`, `d-s`.
pub fn parse_key(name: &str) -> Option<KeyInput> {
    let (mut ctrl, mut shift, mut alt, mut cmd) = (false, false, false, false);
    let mut rest = name;
    const PREFIXES: &[&str] = &["c-", "ctrl-", "d-", "cmd-", "s-", "shift-", "a-", "alt-"];
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(p) = PREFIXES.iter().find(|p| lower.starts_with(**p)) else {
            break;
        };
        match *p {
            "c-" => {
                ctrl = true;
                cmd = true;
            }
            "ctrl-" => ctrl = true,
            "d-" | "cmd-" => cmd = true,
            "s-" | "shift-" => shift = true,
            _ => alt = true,
        }
        rest = &rest[p.len()..];
    }
    let named = rest.to_ascii_lowercase();
    let code = match named.as_str() {
        "esc" => KeyCode::Esc,
        "cr" | "enter" | "return" => KeyCode::Enter,
        "bs" => KeyCode::Backspace,
        "tab" => KeyCode::Tab,
        "del" => KeyCode::Delete,
        "ins" => KeyCode::Insert,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pgup" | "pageup" => KeyCode::PageUp,
        "pgdn" | "pgdown" | "pagedown" => KeyCode::PageDown,
        "lt" => KeyCode::Char('<'),
        "space" => KeyCode::Char(' '),
        s if s.len() >= 2 && s.starts_with('f') && s[1..].parse::<u8>().is_ok() => {
            KeyCode::F(s[1..].parse().ok()?)
        }
        _ => {
            let mut chars = rest.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            KeyCode::Char(c)
        }
    };
    Some(KeyInput {
        code,
        ctrl,
        alt,
        shift,
        cmd,
    })
}

/// Splits `s` into plain characters and `<name>` keys: `"<C-w>x<esc>"`.
pub fn split_keys(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' && chars.peek().is_some_and(|n| n.is_ascii_alphabetic()) {
            let name: String = chars.by_ref().take_while(|c| *c != '>').collect();
            if !plain.is_empty() {
                out.push(std::mem::take(&mut plain));
            }
            out.push(format!("<{name}>"));
        } else {
            plain.push(c);
        }
    }
    if !plain.is_empty() {
        out.push(plain);
    }
    out
}

/// Keys in Vim notation: plain chars, and `<esc>`, `<cr>`, `<C-w>`, `<s-left>`, `<a-up>` ...
/// `"\u{1b}"` in the text is Escape.
pub fn parse_keys(s: &str) -> Option<Vec<KeyInput>> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' && chars.peek().is_some_and(|n| n.is_ascii_alphabetic()) {
            let name: String = chars.by_ref().take_while(|c| *c != '>').collect();
            out.push(parse_key(&name)?);
        } else if c == '\u{1b}' {
            out.push(KeyInput::plain(KeyCode::Esc));
        } else {
            out.push(KeyInput::ch(c));
        }
    }
    Some(out)
}
