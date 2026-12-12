//! Keys as hon matches on them, made from gpui's keystrokes. The shape is iced's, so
//! `match key.as_ref() { Key::Named(Named::Escape) => …, Key::Character("j") => … }` reads
//! as it did.

use gpui::Keystroke;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    KeyPressed { key: Key, modifiers: Modifiers },
    KeyReleased { key: Key, modifiers: Modifiers },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key<C = String> {
    Named(Named),
    /// What the key types, as `?` for shift and `/`.
    Character(C),
    Unidentified,
}

impl Key {
    pub fn as_ref(&self) -> Key<&str> {
        match self {
            Key::Named(n) => Key::Named(*n),
            Key::Character(c) => Key::Character(c.as_str()),
            Key::Unidentified => Key::Unidentified,
        }
    }

    pub fn from_keystroke(k: &Keystroke) -> Key {
        let named = match k.key.as_str() {
            "enter" => Some(Named::Enter),
            "escape" => Some(Named::Escape),
            "space" => Some(Named::Space),
            "tab" => Some(Named::Tab),
            "backspace" => Some(Named::Backspace),
            "delete" => Some(Named::Delete),
            "up" => Some(Named::ArrowUp),
            "down" => Some(Named::ArrowDown),
            "left" => Some(Named::ArrowLeft),
            "right" => Some(Named::ArrowRight),
            "home" => Some(Named::Home),
            "end" => Some(Named::End),
            "pageup" => Some(Named::PageUp),
            "pagedown" => Some(Named::PageDown),
            "f11" => Some(Named::F11),
            _ => None,
        };
        if let Some(n) = named {
            return Key::Named(n);
        }
        let typed = k
            .key_char
            .as_ref()
            .filter(|c| !c.is_empty() && !c.chars().any(char::is_control));
        match typed {
            Some(c) => Key::Character(c.clone()),
            None if k.key.chars().count() == 1 => Key::Character(k.key.clone()),
            None => Key::Unidentified,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Named {
    Enter,
    Escape,
    Space,
    Tab,
    Backspace,
    Delete,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    F11,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    /// ⌘ on a Mac, the Windows key elsewhere.
    pub platform: bool,
}

impl Modifiers {
    pub const SHIFT: Modifiers = Modifiers {
        shift: true,
        control: false,
        alt: false,
        platform: false,
    };

    pub fn shift(self) -> bool {
        self.shift
    }

    pub fn control(self) -> bool {
        self.control
    }

    pub fn alt(self) -> bool {
        self.alt
    }

    /// ⌘ on a Mac, Ctrl elsewhere.
    pub fn command(self) -> bool {
        if cfg!(target_os = "macos") {
            self.platform
        } else {
            self.control
        }
    }
}

impl From<gpui::Modifiers> for Modifiers {
    fn from(m: gpui::Modifiers) -> Modifiers {
        Modifiers {
            shift: m.shift,
            control: m.control,
            alt: m.alt,
            platform: m.platform,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystrokes_become_keys() {
        let k = Keystroke::parse("shift-/").unwrap();
        let k = Keystroke {
            key_char: Some("?".into()),
            ..k
        };
        assert_eq!(Key::from_keystroke(&k), Key::Character("?".into()));
        let k = Keystroke::parse("space").unwrap();
        assert_eq!(Key::from_keystroke(&k).as_ref(), Key::Named(Named::Space));
        let k = Keystroke::parse("cmd-w").unwrap();
        assert_eq!(Key::from_keystroke(&k).as_ref(), Key::Character("w"));
    }
}
