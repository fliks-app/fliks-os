//! Counts the times a film stops for lack of data. No Slint, no player.

use std::time::{Duration, Instant};

/// A load or a jump fills the cache again: no stall this soon after.
const GRACE: Duration = Duration::from_secs(5);
const WINDOW: Duration = Duration::from_secs(5 * 60);
const MANY: usize = 3;

#[derive(Default)]
pub struct Stalls {
    past: Vec<Instant>,
    /// The wait under way, and whether it counts: decided where it begins.
    waiting: Option<bool>,
    disturbed: Option<Instant>,
}

impl Stalls {
    /// Loading, seeking, paused or a silent server: what stops now is no stall.
    pub fn disturbed(&mut self, now: Instant) {
        (self.waiting, self.disturbed) = (None, Some(now));
    }

    pub fn tick(&mut self, now: Instant, stalled: bool) {
        if stalled {
            self.waiting.get_or_insert(self.disturbed.is_none_or(|at| now - at >= GRACE));
        } else if self.waiting.take() == Some(true) {
            self.past.retain(|&at| now - at < WINDOW);
            self.past.push(now);
        }
    }

    /// Three stalls within the window.
    pub fn many(&self, now: Instant) -> bool {
        self.past.iter().filter(|&&at| now - at < WINDOW).count() >= MANY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stall(stalls: &mut Stalls, at: Instant) -> bool {
        stalls.tick(at, true);
        stalls.tick(at + Duration::from_secs(1), false);
        stalls.many(at + Duration::from_secs(1))
    }

    #[test]
    fn three_stalls_in_a_few_minutes_count_and_far_ones_do_not() {
        let (mut stalls, start) = (Stalls::default(), Instant::now());
        let at = |s| start + Duration::from_secs(s);
        assert!(!stall(&mut stalls, at(0)) && !stall(&mut stalls, at(60)));
        assert!(stall(&mut stalls, at(120)));
        assert!(!stall(&mut stalls, at(1000)), "the old ones are forgotten");
    }

    #[test]
    fn a_jump_or_a_silent_server_is_no_stall() {
        let (mut stalls, start) = (Stalls::default(), Instant::now());
        let at = |s| start + Duration::from_secs(s);
        (0..5).for_each(|i| {
            stalls.disturbed(at(i * 10));
            assert!(!stall(&mut stalls, at(i * 10 + 2)), "still filling");
        });
        stalls.disturbed(at(60));
        stalls.tick(at(62), true);
        stalls.tick(at(80), true);
        stalls.tick(at(81), false);
        assert!(stalls.past.is_empty(), "a long wait after a jump");
        stalls.tick(at(100), true);
        stalls.disturbed(at(101));
        stalls.tick(at(102), false);
        assert!(stalls.past.is_empty(), "the server went silent meanwhile");
    }
}
