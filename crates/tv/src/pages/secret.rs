//! A password being typed: dots, "Show" beside the field, the last character readable a moment.

use fliks_core::focus::Key;
use slint::{ComponentHandle, Timer};

use crate::{AppWindow, KeyboardData};

pub struct Secret {
    revealed: bool,
    /// Focus is on "Show".
    pub on_reveal: bool,
    /// The last character typed has been shown long enough.
    pub hide: bool,
    pub timer: Timer,
}

/// What the entry page shows of it.
#[derive(Default)]
pub struct Shown {
    pub secret: bool,
    pub revealed: bool,
    pub focused: bool,
}

/// Dots; with `hide` false the last character is left readable.
fn masked(text: &str, hide: bool) -> String {
    let mut chars = text.chars();
    let last = chars.next_back().map(|c| if hide { '•' } else { c });
    chars.map(|_| '•').chain(last).collect()
}

impl Secret {
    pub fn new(revealed: bool) -> Self {
        Self { revealed, on_reveal: false, hide: false, timer: Timer::default() }
    }

    /// True when the key was for "Show"; `top`: the keyboard is on its first row.
    pub fn key(&mut self, key: Key, top: bool) -> bool {
        match key {
            Key::Ok if self.on_reveal => self.revealed = !self.revealed,
            Key::Down if self.on_reveal => self.on_reveal = false,
            _ if self.on_reveal => {}
            Key::Up if top => self.on_reveal = true,
            _ => return false,
        }
        true
    }

    /// After the keyboard was drawn; `secret` false for a field that is not a password.
    pub fn draw(&self, window: &AppWindow, text: &str, secret: bool) -> Shown {
        if secret && !self.revealed {
            window.global::<KeyboardData>().set_text(masked(text, self.hide).into());
        }
        Shown { secret, revealed: self.revealed, focused: self.on_reveal }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_last_character_shows() {
        assert_eq!(super::masked("abc", false), "••c");
        assert_eq!(super::masked("abc", true), "•••");
        assert_eq!(super::masked("", false), "");
    }
}
