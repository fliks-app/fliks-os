//! One line of characters, several layers: `Play/Pause` goes to the next one.

use crate::focus::{Focus, Key, Vertical};

pub const LAYERS: [&str; 6] = [
    "abcdefghijklmnopqrstuvwxyz",
    "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    "1234567890.:-_/@",
    ".@-_:/!\"#$%&'()*+,;<=>?[\\]^`{|}~",
    "àâäáçéèêëíîïñóôöúùûüÿœæß",
    "ÀÂÄÁÇÉÈÊËÍÎÏÑÓÔÖÚÙÛÜŸŒÆ",
];

const MODES: usize = 0;
const LINE: usize = 1;
const SUBMIT: usize = 2;

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    None,
    Changed,
    Submit,
    /// Focus wants to leave through the bottom.
    Leave,
}

pub struct Keyboard {
    pub text: String,
    layer: usize,
    focus: Focus,
    submit: bool,
}

impl Keyboard {
    /// `submit`: whether a button sits under the line.
    pub fn new(text: &str, layer: usize, submit: bool) -> Self {
        let mut keyboard = Self { text: text.into(), layer, focus: Focus::new(&[], Vertical::Align), submit };
        keyboard.set_layer(layer);
        keyboard.focus.set(LINE, 1);
        keyboard
    }

    pub fn layer(&self) -> usize {
        self.layer
    }

    /// 0: layers, 1: the line (space, characters, delete), 2: submit.
    pub fn row(&self) -> usize {
        self.focus.row()
    }

    pub fn col(&self) -> usize {
        self.focus.col()
    }

    /// The delete key has the focus: holding OK may repeat it.
    pub fn on_delete(&self) -> bool {
        self.row() == LINE && self.col() == self.chars() + 1
    }

    fn chars(&self) -> usize {
        LAYERS[self.layer].chars().count()
    }

    /// The accented layers are for names and passwords: a search finds "é" from "e".
    pub fn layers(&self) -> usize {
        if self.submit { LAYERS.len() } else { 4 }
    }

    fn set_layer(&mut self, layer: usize) {
        self.layer = layer % self.layers();
        self.focus.resize(&[self.layers(), self.chars() + 2, usize::from(self.submit)]);
    }

    pub fn press(&mut self, key: Key) -> Event {
        match key {
            Key::PlayPause => self.set_layer(self.layer + 1),
            Key::Rewind => return self.delete(),
            Key::Forward => return self.type_char(' '),
            Key::Ok => return self.activate(),
            Key::Left | Key::Right if self.row() == LINE && !self.focus.press(key) => {
                self.focus.set(LINE, if key == Key::Left { self.chars() + 1 } else { 0 });
            }
            Key::Left | Key::Right if self.row() == LINE => {}
            Key::Down if !self.focus.press(key) => return Event::Leave,
            Key::Down => {}
            Key::Up if self.row() == LINE => self.focus.set(MODES, self.layer),
            _ => {
                self.focus.press(key);
            }
        }
        Event::None
    }

    fn activate(&mut self) -> Event {
        match (self.row(), self.col()) {
            (MODES, layer) => {
                self.set_layer(layer);
                self.focus.set(LINE, 1);
                Event::None
            }
            (SUBMIT, _) => Event::Submit,
            (_, 0) => self.type_char(' '),
            (_, col) => match LAYERS[self.layer].chars().nth(col - 1) {
                Some(c) => self.type_char(c),
                None => self.delete(),
            },
        }
    }

    /// Also the entry point of a real keyboard.
    pub fn type_char(&mut self, c: char) -> Event {
        self.text.push(c);
        Event::Changed
    }

    /// Enter on a real keyboard, once something was typed on it: the text is done.
    pub fn enter(&self) -> Event {
        if self.submit { Event::Submit } else { Event::Leave }
    }

    pub fn delete(&mut self) -> Event {
        if self.text.pop().is_some() { Event::Changed } else { Event::None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_printable_ascii_character_can_be_typed() {
        let mut all: Vec<char> = LAYERS[..4].iter().flat_map(|l| l.chars()).chain([' ']).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all, (' '..='~').collect::<Vec<_>>());
    }

    #[test]
    fn every_sign_of_the_digits_page_is_with_the_symbols_too() {
        assert!(LAYERS[2].chars().filter(|c| !c.is_ascii_digit()).all(|c| LAYERS[3].contains(c)));
    }

    #[test]
    fn typing_wraps_around_and_deletes() {
        let mut k = Keyboard::new("", 0, true);
        k.press(Key::Ok);
        k.press(Key::Left);
        k.press(Key::Left);
        assert!(k.on_delete());
        assert_eq!(k.press(Key::Ok), Event::Changed, "the delete key, reached from the left end");
        assert_eq!(k.text, "");
        assert_eq!(k.press(Key::Rewind), Event::None);
        k.press(Key::Right);
        k.press(Key::Ok);
        assert_eq!(k.text, " ");
    }

    #[test]
    fn a_chosen_layer_takes_focus_back_to_the_line() {
        let mut k = Keyboard::new("", 0, true);
        k.press(Key::Up);
        k.press(Key::Right);
        k.press(Key::Ok);
        assert_eq!((k.layer(), k.row(), k.col()), (1, 1, 1));
    }

    #[test]
    fn a_form_has_accents_and_a_search_has_not() {
        let mut form = Keyboard::new("", 3, true);
        form.press(Key::PlayPause);
        assert_eq!(form.layer(), 4);
        form.press(Key::Up);
        assert_eq!(form.col(), 4, "its pill, reached with the arrows");
        form.press(Key::Ok);
        for _ in 0..5 {
            form.press(Key::Right);
        }
        form.press(Key::Ok);
        assert_eq!(form.text, "é");
        form.press(Key::Rewind);
        assert_eq!(form.text, "", "a whole character is deleted");
        assert_eq!(LAYERS[5], LAYERS[4].replace('ß', "").to_uppercase(), "every accent has its capital");
        let mut search = Keyboard::new("", 3, false);
        search.press(Key::PlayPause);
        assert_eq!(search.layer(), 0);
    }

    #[test]
    fn a_shorter_layer_keeps_focus_on_the_line() {
        let mut k = Keyboard::new("", 1, false);
        for _ in 0..26 {
            k.press(Key::Right);
        }
        k.press(Key::PlayPause);
        assert_eq!((k.layer(), k.row(), k.col()), (2, 1, 17));
        assert_eq!(k.press(Key::Down), Event::Leave);
    }
}
