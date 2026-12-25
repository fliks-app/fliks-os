//! Says that the card can no longer be written: the check of a new start tells what becomes of it.

use fliks_system::health::{self, Card};

use super::battery::QUIET;
use super::*;

impl App {
    /// Once a day at most, and never over a film.
    pub(super) fn watch_card(&mut self, now: Instant) {
        if self.card_asked.is_some_and(|at| now.saturating_duration_since(at) < QUIET)
            || self.confirm.is_some()
            || self.playing.is_some()
            || self.covered()
            || health::card() != Card::ReadOnly
        {
            return;
        }
        self.card_asked = Some(now);
        self.confirm = Some(Question::new(Ask::Card));
        self.update();
    }
}
