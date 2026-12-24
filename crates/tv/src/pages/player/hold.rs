//! What standby does to a playback.

use fliks_core::playback::Player;

use super::Session;

impl Session {
    /// Neither stopped on an error nor ended and waiting for a key.
    pub fn runs(&self) -> bool {
        self.trouble.is_none() && !self.ended
    }

    /// Also holds for a file on its way.
    pub fn set_paused(&mut self, player: &mut dyn Player, paused: bool) {
        match &mut self.playback {
            Some(playback) => playback.set_paused(player, paused),
            None => player.set_paused(paused),
        }
        self.position.paused = paused;
        // With no session yet, `start` asks for it.
        self.held = paused && self.playback.is_none();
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
    struct Paused(bool);

    impl Player for Paused {
        fn load(&mut self, _: &Load) {}
        fn line_up(&mut self, _: Option<&Load>) {}
        fn set_paused(&mut self, paused: bool) {
            self.0 = paused;
        }
        fn seek(&mut self, _: f64) {}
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

    #[test]
    fn an_episode_waiting_for_a_key_does_not_run() {
        let mut session = Session::new(1, Target { media: 1, episode: Some(2) });
        assert!(session.runs());
        session.ended = true;
        assert!(!session.runs(), "the saver and the updates may come");
    }
}
