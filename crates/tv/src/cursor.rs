//! Focus on a list followed by a row of buttons, kept on the same item while the list changes.

use fliks_core::focus::{Key, SCREEN};

#[derive(Debug)]
pub struct Cursor<T> {
    items: Vec<T>,
    at: usize,
    /// How many of the last items are buttons side by side.
    buttons: usize,
}

impl<T> Default for Cursor<T> {
    fn default() -> Self {
        Self { items: Vec::new(), at: 0, buttons: 0 }
    }
}

impl<T: PartialEq + Clone> Cursor<T> {
    pub fn set(&mut self, list: Vec<T>, buttons: Vec<T>) {
        let current = self.current().cloned();
        self.buttons = buttons.len();
        self.items = list;
        self.items.extend(buttons);
        let kept = current.and_then(|c| self.items.iter().position(|i| *i == c));
        self.at = kept.unwrap_or(self.at).min(self.items.len().saturating_sub(1));
    }

    /// A list whose focused item is gone hands the focus to the one before, not to its successor.
    pub fn set_back(&mut self, list: Vec<T>) {
        if self.current().is_some_and(|c| !list.contains(c)) {
            self.at = self.at.saturating_sub(1);
        }
        self.set(list, Vec::new());
    }

    pub fn list(&self) -> &[T] {
        &self.items[..self.items.len() - self.buttons]
    }

    pub fn current(&self) -> Option<&T> {
        self.items.get(self.at)
    }

    pub fn focus(&mut self, item: &T) {
        if let Some(at) = self.items.iter().position(|i| i == item) {
            self.at = at;
        }
    }

    /// False when the key leads nowhere, so the caller can leave the area.
    pub fn press(&mut self, key: Key) -> bool {
        let list = self.items.len() - self.buttons;
        let to = match key {
            Key::Up if self.at >= list => list.checked_sub(1),
            Key::Up => self.at.checked_sub(1),
            Key::Down if self.at < list => Some(self.at + 1).filter(|&i| i < self.items.len()),
            Key::Left if self.at > list => Some(self.at - 1),
            Key::Right if self.at >= list => Some(self.at + 1).filter(|&i| i < self.items.len()),
            Key::Rewind if self.at < list => Some(self.at.saturating_sub(SCREEN)).filter(|&i| i != self.at),
            Key::Forward if self.at < list => Some((self.at + SCREEN).min(list - 1)).filter(|&i| i != self.at),
            _ => None,
        };
        if let Some(to) = to {
            self.at = to;
        }
        to.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vanished_item_leaves_the_focus_before_it() {
        let mut c = Cursor::default();
        c.set_back(vec![1, 2, 3]);
        c.focus(&2);
        c.set_back(vec![1, 3]);
        assert_eq!(c.current(), Some(&1));
    }

    #[test]
    fn rewind_and_forward_stay_in_the_list() {
        let mut c = Cursor::default();
        c.set((0..10).collect(), vec![100]);
        assert!(c.press(Key::Forward) && c.press(Key::Forward) && !c.press(Key::Forward));
        assert_eq!(c.current(), Some(&9), "not onto the button");
        assert!(c.press(Key::Rewind) && c.press(Key::Rewind) && !c.press(Key::Rewind));
        assert_eq!(c.current(), Some(&0));
    }

    #[test]
    fn focus_stays_on_its_item_and_reaches_the_buttons() {
        let mut c = Cursor::default();
        c.set(vec![1, 2, 3], vec![10, 11]);
        assert!(c.press(Key::Down));
        c.set(vec![5, 1, 2, 3], vec![10, 11]);
        assert_eq!(c.current(), Some(&2));
        // Gone: the item now at its place.
        c.set(vec![5, 1, 3], vec![10, 11]);
        assert_eq!(c.current(), Some(&3));
        assert!(c.press(Key::Down) && !c.press(Key::Down) && !c.press(Key::Left));
        assert!(c.press(Key::Right) && !c.press(Key::Right));
        assert!(c.press(Key::Up));
        assert_eq!(c.current(), Some(&3));
    }
}
