//! 押されたキーを、設定に書く形や、画面での意味に直す。

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Escape,
    Enter,
    Tab,
    Backspace,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Function(u32),
    /// 修飾キーなしで、そのキーに刻まれている文字。英字は小文字。
    Char(char),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Press {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// 押しっぱなしによる繰り返し。
    pub again: bool,
}

impl Press {
    /// 修飾キーなしの文字。
    pub fn plain(&self) -> Option<char> {
        match self.key {
            Key::Char(c) if !(self.ctrl || self.alt || self.win) => Some(c),
            _ => None,
        }
    }
    /// 設定での書き方。ショートカットに使えないキーなら `None`。
    pub fn written(&self) -> Option<String> {
        let name = match self.key {
            Key::Function(n) => format!("F{n}"),
            Key::Char(c) if c.is_ascii_alphanumeric() => c.to_ascii_uppercase().to_string(),
            // 日本語配列では、同じ場所に「^」がある
            Key::Char('=' | '^') => "=".into(),
            Key::Char(c @ ('-' | ',' | '.')) => c.to_string(),
            _ => return None,
        };
        let held = [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+"), (self.win, "Win+")];
        Some(held.into_iter().filter(|h| h.0).map(|h| h.1).collect::<String>() + &name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_written_the_way_settings_store_them() {
        let p = |key, ctrl, alt| Press { key, ctrl, alt, shift: false, win: false, again: false };
        assert_eq!(p(Key::Char('^'), false, true).written().as_deref(), Some("Alt+="));
        assert_eq!(p(Key::Function(12), true, true).written().as_deref(), Some("Ctrl+Alt+F12"));
        assert_eq!(p(Key::Char('a'), false, false).written().as_deref(), Some("A"));
        assert_eq!(p(Key::Char(' '), true, false).written(), None);
        assert_eq!((p(Key::Char('c'), true, false).plain(), p(Key::Char('c'), false, false).plain()), (None, Some('c')));
    }
}
