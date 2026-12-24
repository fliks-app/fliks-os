//! What is remembered of a film while no TV is there.

use std::time::{Duration, Instant};

/// A TV gone longer than this finds its film paused: nobody may be watching it any more.
const AWAY: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct Away {
    /// No TV: a film does not play until there is one.
    pub held: bool,
    /// Held while playing: it plays again with the TV.
    resume: bool,
    since: Option<Instant>,
}

impl Away {
    /// The TV is gone; true when what plays has to be paused.
    pub fn leave(&mut self, playing: bool, now: Instant) -> bool {
        if !self.held {
            self.since = Some(now);
        }
        self.held = true;
        self.resume |= playing;
        playing
    }

    /// The TV is back; true when what was paused for it plays again.
    pub fn back(&mut self, now: Instant) -> bool {
        self.held = false;
        let soon = self.since.take().is_none_or(|since| now.duration_since(since) < AWAY);
        std::mem::take(&mut self.resume) && soon
    }

    /// Whether a file starts paused. Only a picture waits for the TV: music may be heard elsewhere.
    pub fn load(&mut self, picture: bool, paused: bool) -> bool {
        let held = self.held && picture;
        if held && !paused {
            self.wished();
        }
        self.resume &= picture;
        paused || held
    }

    /// Whether to pause, when asked for `paused`; while held, the wish is kept for later.
    pub fn set_paused(&mut self, picture: bool, paused: bool) -> bool {
        let held = self.held && picture;
        if held {
            if paused {
                self.resume = false;
            } else {
                self.wished();
            }
        }
        paused || held
    }

    /// Asked to play with no TV: the time it may be gone starts again.
    fn wished(&mut self) {
        (self.resume, self.since) = (true, Some(Instant::now()));
    }

    pub fn stop(&mut self) {
        self.resume = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_plays_again_with_a_tv_back_soon() {
        let (mut away, now) = (Away::default(), Instant::now());
        assert!(away.leave(true, now));
        assert!(away.back(now + Duration::from_secs(10)));
        assert!(!away.back(now + Duration::from_secs(20)), "only once");
        away.leave(true, now);
        assert!(!away.back(now + AWAY), "gone too long");
        away.leave(false, now);
        assert!(!away.back(now), "it was paused already");
    }

    #[test]
    fn a_film_asked_for_long_after_the_tv_went_still_plays_with_it() {
        let now = Instant::now();
        let Some(long_ago) = now.checked_sub(AWAY * 2) else { return };
        let mut away = Away::default();
        away.leave(false, long_ago);
        assert!(away.load(true, false));
        assert!(away.back(now));
        away.leave(false, long_ago);
        assert!(away.set_paused(true, false));
        assert!(away.back(now));
    }

    #[test]
    fn standby_and_unplug_in_either_order_leave_it_paused() {
        let now = Instant::now();
        let mut unplugged_first = Away::default();
        unplugged_first.leave(true, now);
        assert!(unplugged_first.set_paused(true, true));
        assert!(!unplugged_first.back(now));
        let mut standby_first = Away::default();
        standby_first.leave(false, now);
        assert!(!standby_first.back(now));
    }

    #[test]
    fn a_film_loaded_without_a_tv_waits_and_music_does_not() {
        let (mut away, now) = (Away::default(), Instant::now());
        away.leave(false, now);
        assert!(away.load(true, false));
        // The session loads it again, now paused as it sees it.
        assert!(away.load(true, true));
        assert!(away.back(now));
        away.leave(false, now);
        assert!(!away.load(false, false) && !away.set_paused(false, false));
        assert!(!away.back(now));
    }
}
