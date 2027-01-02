//! What standby does to a playback.

use std::time::{Duration, Instant};

use fliks_core::playback::{Player, stepped_back};

use super::{Session, credits_start};

/// A shorter pause is not stepped back from: the jump itself costs a second on the box.
const LONG_PAUSE: Duration = Duration::from_secs(30);
const RECAP: f64 = 5.0;

impl Session {
    /// Neither stopped on an error nor ended and waiting for a key.
    pub fn runs(&self) -> bool {
        self.trouble.is_none() && !self.ended
    }

    /// Also holds for a file on its way.
    pub fn set_paused(&mut self, player: &mut dyn Player, paused: bool) {
        if paused {
            if !self.position.paused && self.picture_since.is_some() {
                self.paused_at = Some(Instant::now());
            }
        // A party has the place: stepping back would only be sought over again.
        } else if self.paused_at.take().is_some_and(|at| at.elapsed() >= LONG_PAUSE) && !self.party {
            let markers = self.playback.as_ref().map(|p| p.info().markers).unwrap_or_default();
            let at = self.position.seconds;
            let mut to = stepped_back(at, RECAP, markers);
            // Back before the credits would offer again a next episode the viewer refused.
            let (duration, credits) = (self.context().duration, credits_start(markers.outro, self.context().duration));
            if duration > 0.0 && at >= credits {
                to = to.max(credits);
            }
            // Exact: a keyframe may fall before a marker, or land in an intro.
            if to < at {
                self.step_back(player, to);
            }
        }
        match &mut self.playback {
            Some(playback) => playback.set_paused(player, paused),
            None => player.set_paused(paused),
        }
        self.position.paused = paused;
        // With no session yet, `start` asks for it.
        self.held = paused && self.playback.is_none();
    }

    /// Not the viewer's move: the kept place of a resume still holds.
    fn step_back(&mut self, player: &mut dyn Player, to: f64) {
        player.seek_exact(to);
        self.moved(to);
    }

    /// Paused where it is, even if it is still loading, and no next episode by itself.
    pub fn hold(&mut self, player: &mut dyn Player) {
        self.set_paused(player, true);
        self.controls.countdown.cancel();
    }
}

#[cfg(test)]
mod tests {
    use fliks_core::playback::{Load, PlayerEvent, Position, SubtitleSource};

    use super::super::Target;
    use super::*;

    #[derive(Default)]
    struct Paused(bool, Vec<f64>);

    /// A seek that may land on a keyframe is told apart: negative.
    const ROUGH: f64 = -1.0;

    impl Player for Paused {
        fn load(&mut self, _: &Load) {}
        fn line_up(&mut self, _: Option<&Load>) {}
        fn set_paused(&mut self, paused: bool) {
            self.0 = paused;
        }
        fn seek(&mut self, to: f64) {
            self.1.push(to * ROUGH);
        }
        fn seek_exact(&mut self, to: f64) {
            self.1.push(to);
        }
        fn stop(&mut self) {}
        fn set_audio(&mut self, _: usize) {}
        fn set_subtitle(&mut self, _: Option<&SubtitleSource>, _: bool) {}
        fn position(&self) -> Position {
            Position::default()
        }
        fn poll(&mut self) -> Option<PlayerEvent> {
            None
        }
    }

    #[test]
    fn a_hold_before_the_session_is_kept_for_it() {
        let mut session = Session::new(1, Target { media: 1, episode: None });
        let mut player = Paused::default();
        session.hold(&mut player);
        assert!(player.0 && session.held && session.position.paused);
    }

    /// Where it jumps when played again after a pause of `secs` at `at`.
    fn replayed(secs: u64, at: f64, moved: bool) -> Vec<f64> {
        let mut session = Session::new(1, Target { media: 1, episode: None });
        let mut player = Paused::default();
        session.picture_since = Some(Instant::now());
        session.position.seconds = at;
        session.set_paused(&mut player, true);
        session.paused_at = Instant::now().checked_sub(Duration::from_secs(secs));
        // A second pause does not start the count again.
        session.set_paused(&mut player, true);
        if moved {
            session.sought(at + 60.0);
        }
        session.set_paused(&mut player, false);
        assert!(!player.0);
        player.1
    }

    #[test]
    fn a_long_pause_steps_back_five_seconds() {
        assert_eq!(replayed(31, 100.0, false), [95.0]);
        assert_eq!(replayed(29, 100.0, false), [0.0; 0]);
        assert_eq!(replayed(31, 3.0, false), [0.0]);
        assert_eq!(replayed(31, 0.0, false), [0.0; 0]);
        assert_eq!(replayed(31, 100.0, true), [0.0; 0], "the viewer moved");
    }

    #[test]
    fn a_party_resumes_where_it_paused() {
        let mut session = Session::new(1, Target { media: 1, episode: None });
        let mut player = Paused::default();
        session.picture_since = Some(Instant::now());
        (session.position.seconds, session.party) = (100.0, true);
        session.set_paused(&mut player, true);
        session.paused_at = Instant::now().checked_sub(LONG_PAUSE);
        session.set_paused(&mut player, false);
        assert_eq!(player.1, [0.0; 0]);
    }

    #[test]
    fn a_step_back_stays_in_the_credits() {
        let at = |seconds| {
            let mut session = Session::new(1, Target { media: 1, episode: Some(2) });
            let mut player = Paused::default();
            session.picture_since = Some(Instant::now());
            (session.position.seconds, session.position.duration) = (seconds, 600.0);
            session.set_paused(&mut player, true);
            session.paused_at = Instant::now().checked_sub(LONG_PAUSE);
            session.set_paused(&mut player, false);
            player.1
        };
        assert_eq!(at(592.0), [590.0]);
        assert_eq!(at(597.0), [592.0], "exact: a keyframe could fall before the credits");
        assert_eq!(at(589.0), [584.0], "not reached yet");
    }

    #[test]
    fn a_chapter_is_exact_and_keeps_no_place() {
        let mut session = Session::new(1, Target { media: 1, episode: None });
        let mut player = Paused::default();
        session.kept = Some(125.0);
        session.seek_exact(&mut player, 70.0);
        session.seek(&mut player, 40.0);
        assert_eq!((player.1, session.kept), (vec![70.0, 40.0 * ROUGH], None));
    }

    #[test]
    fn a_step_back_keeps_the_place_of_a_resume() {
        let mut session = Session::new(1, Target { media: 1, episode: None });
        let mut player = Paused::default();
        session.picture_since = Some(Instant::now());
        (session.position.seconds, session.kept) = (117.0, Some(125.0));
        session.set_paused(&mut player, true);
        session.paused_at = Instant::now().checked_sub(LONG_PAUSE);
        session.set_paused(&mut player, false);
        assert_eq!((player.1, session.kept), (vec![112.0], Some(125.0)));
    }

    #[test]
    fn a_hold_without_a_picture_steps_nowhere() {
        let mut session = Session::new(1, Target { media: 1, episode: None });
        let mut player = Paused::default();
        session.hold(&mut player);
        assert!(session.paused_at.is_none());
    }

    #[test]
    fn an_episode_waiting_for_a_key_does_not_run() {
        let mut session = Session::new(1, Target { media: 1, episode: Some(2) });
        assert!(session.runs());
        session.ended = true;
        assert!(!session.runs(), "the saver and the updates may come");
    }
}
