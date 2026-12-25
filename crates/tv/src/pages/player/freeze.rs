//! Sees a picture that should move and does not. No Slint, no player.

use std::time::{Duration, Instant};

const FROZEN: Duration = Duration::from_secs(20);

#[derive(Default)]
pub struct Freeze {
    at: f64,
    since: Option<Instant>,
    told: bool,
}

impl Freeze {
    /// Nothing should move now: paused, loading, jumping or short of film.
    pub fn rest(&mut self) {
        self.since = None;
    }

    /// True once for each place the picture stops at.
    pub fn tick(&mut self, now: Instant, position: f64) -> bool {
        if position != self.at {
            (self.at, self.since, self.told) = (position, Some(now), false);
        }
        let since = *self.since.get_or_insert(now);
        !self.told && now - since >= FROZEN && {
            self.told = true;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_freeze_is_seen_once_and_a_rest_is_none() {
        let (mut freeze, start) = (Freeze::default(), Instant::now());
        let at = |s| start + Duration::from_secs(s);
        assert!(!freeze.tick(at(0), 5.0) && !freeze.tick(at(19), 5.0));
        assert!(freeze.tick(at(20), 5.0));
        assert!(!freeze.tick(at(90), 5.0), "told already");
        freeze.rest();
        assert!(!freeze.tick(at(100), 5.0) && !freeze.tick(at(200), 5.0), "the same one after a pause");
        assert!(!freeze.tick(at(201), 6.0));
        freeze.rest();
        assert!(!freeze.tick(at(300), 6.0) && !freeze.tick(at(319), 6.0), "counted anew after a rest");
        assert!(freeze.tick(at(320), 6.0), "another one");
    }
}
