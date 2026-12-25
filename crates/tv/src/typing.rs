//! What the keys of a real keyboard type: the box reads them as codes, with no layout of its own.

use fliks_system::input::Action;

/// US English: the codes from 2, plain and with Shift.
const US: [(u16, &str, &str); 5] = [
    (2, "1234567890-=", "!@#$%^&*()_+"),
    (16, "qwertyuiop[]", "QWERTYUIOP{}"),
    (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    (86, "\\", "|"),
];
/// French AZERTY. A space in the second line: nothing there.
const FR: [(u16, &str, &str); 5] = [
    (2, "&é\"'(-è_çà)=", "1234567890°+"),
    (16, "azertyuiop^$", "AZERTYUIOP¨£"),
    (30, "qsdfghjklmù²", "QSDFGHJKLM% "),
    (43, "*wxcvbn,;:!", "µWXCVBN?./§"),
    (86, "<", ">"),
];
/// French AltGr, by code.
const ALT_GR: [(u16, char); 13] = [
    (3, '~'),
    (4, '#'),
    (5, '{'),
    (6, '['),
    (7, '|'),
    (8, '`'),
    (9, '\\'),
    (10, '^'),
    (11, '@'),
    (12, ']'),
    (13, '}'),
    (18, '€'),
    (27, '¤'),
];
const PAD: [(u16, char); 16] = [
    (55, '*'),
    (71, '7'),
    (72, '8'),
    (73, '9'),
    (74, '-'),
    (75, '4'),
    (76, '5'),
    (77, '6'),
    (78, '+'),
    (79, '1'),
    (80, '2'),
    (81, '3'),
    (82, '0'),
    (83, '.'),
    (98, '/'),
    (57, ' '),
];
/// Each letter and what the circumflex and the diaeresis make of it.
const ACCENTS: [(char, char, char); 12] = [
    ('a', 'â', 'ä'),
    ('e', 'ê', 'ë'),
    ('i', 'î', 'ï'),
    ('o', 'ô', 'ö'),
    ('u', 'û', 'ü'),
    ('y', 'ŷ', 'ÿ'),
    ('A', 'Â', 'Ä'),
    ('E', 'Ê', 'Ë'),
    ('I', 'Î', 'Ï'),
    ('O', 'Ô', 'Ö'),
    ('U', 'Û', 'Ü'),
    ('Y', 'Ŷ', 'Ÿ'),
];

#[derive(Default)]
pub struct Typing {
    shift: [bool; 2],
    alt_gr: bool,
    caps: bool,
    /// The accent waiting for its letter.
    dead: Option<char>,
}

impl Typing {
    /// Keeps track of the keys that change what the others type.
    pub fn note(&mut self, code: u16, action: Action) {
        let down = action != Action::Release;
        match code {
            42 => self.shift[0] = down,
            54 => self.shift[1] = down,
            100 => self.alt_gr = down,
            58 if action == Action::Press => self.caps = !self.caps,
            _ => {}
        }
    }

    /// The characters this key adds: none for a key that types nothing, or an accent still waiting.
    pub fn press(&mut self, code: u16, french: bool) -> String {
        let Some(c) = self.char(code, french) else { return String::new() };
        let dead_key = french && code == 26 && !self.alt_gr;
        let Some(accent) = self.dead.take() else {
            if dead_key {
                self.dead = Some(c);
                return String::new();
            }
            return c.into();
        };
        let made = ACCENTS.iter().find(|a| a.0 == c).map(|a| if accent == '^' { a.1 } else { a.2 });
        match made {
            Some(made) => made.into(),
            None if c == ' ' => accent.into(),
            None => [accent, c].iter().collect(),
        }
    }

    fn char(&self, code: u16, french: bool) -> Option<char> {
        if let Some(&(_, c)) = PAD.iter().find(|p| p.0 == code) {
            return Some(c);
        }
        if self.alt_gr && french {
            return ALT_GR.iter().find(|a| a.0 == code).map(|a| a.1);
        }
        let rows = if french { &FR } else { &US };
        let (start, plain, shifted) = rows.iter().rfind(|r| r.0 <= code)?;
        let at = usize::from(code - start);
        let letter = plain.chars().nth(at)?;
        // Caps Lock only turns letters.
        let upper = self.shift.contains(&true) ^ (self.caps && letter.is_ascii_alphabetic());
        let c = if upper { shifted.chars().nth(at)? } else { letter };
        (c != ' ').then_some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(typing: &mut Typing, french: bool, codes: &[u16]) -> String {
        codes.iter().map(|&c| typing.press(c, french)).collect()
    }

    #[test]
    fn english_types_qwerty_with_shift() {
        let mut typing = Typing::default();
        assert_eq!(typed(&mut typing, false, &[16, 17, 2, 57, 43, 50, 53]), "qw1 \\m/");
        typing.note(54, Action::Press);
        assert_eq!(typed(&mut typing, false, &[16, 3, 40]), "Q@\"");
        typing.note(54, Action::Release);
        assert_eq!(typed(&mut typing, false, &[16, 28, 103, 42, 14]), "q", "keys that type nothing");
    }

    #[test]
    fn french_types_azerty_with_shift_and_alt_gr() {
        let mut typing = Typing::default();
        assert_eq!(typed(&mut typing, true, &[16, 17, 3, 11, 39, 40, 43, 50, 86]), "azéàmù*,<");
        typing.note(42, Action::Press);
        assert_eq!(typed(&mut typing, true, &[16, 2, 51, 41]), "A1.", "Shift on ² types nothing");
        typing.note(42, Action::Release);
        typing.note(100, Action::Press);
        assert_eq!(typed(&mut typing, true, &[11, 4, 18, 16]), "@#€");
    }

    #[test]
    fn caps_lock_turns_letters_only() {
        let mut typing = Typing::default();
        typing.note(58, Action::Press);
        typing.note(58, Action::Release);
        assert_eq!(typed(&mut typing, true, &[16, 3, 50]), "Aé,");
    }

    #[test]
    fn an_accent_waits_for_its_letter() {
        let mut typing = Typing::default();
        assert_eq!(typed(&mut typing, true, &[26, 18, 26, 57, 26, 45]), "ê^^x");
        typing.note(42, Action::Press);
        assert_eq!(typing.press(26, true), "");
        typing.note(42, Action::Release);
        assert_eq!(typing.press(22, true), "ü");
    }
}
