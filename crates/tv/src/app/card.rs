//! Says that the card can no longer be written: the check of a new start tells what becomes of it.

use fliks_system::health::{self, Card};

use super::*;

impl App {
    /// Once a run, and never over a film.
    pub(super) fn watch_card(&mut self) {
        if self.card_asked || self.confirm.is_some() || self.playing.is_some() || self.covered() || health::card() != Card::ReadOnly {
            return;
        }
        self.card_asked = true;
        self.confirm = Some(Question::new(Ask::Card));
        self.update();
    }
}
