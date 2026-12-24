//! What standby does to a playback.

use fliks_core::playback::Player;

use super::Session;
use crate::video::Video;

impl Session {
    /// Neither stopped on an error nor ended and waiting for a key.
    pub fn runs(&self) -> bool {
        self.trouble.is_none() && !self.ended
    }

    /// Paused where it is, even if it is still loading, and no next episode by itself.
    pub fn hold(&mut self, video: &mut Video) {
        video.set_paused(true);
        self.position.paused = true;
        self.controls.countdown.cancel();
        self.held = !video.has_picture();
    }
}

#[cfg(test)]
mod tests {
    use super::super::Target;
    use super::*;

    #[test]
    fn an_episode_waiting_for_a_key_does_not_run() {
        let mut session = Session::new(1, Target { media: 1, episode: Some(2) });
        assert!(session.runs());
        session.ended = true;
        assert!(!session.runs(), "the saver and the updates may come");
    }
}
