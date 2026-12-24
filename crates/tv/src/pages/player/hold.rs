//! What standby does to a playback.

use fliks_core::playback::Player;

use super::Session;
use crate::video::Video;

impl Session {
    /// Not stopped on an error.
    pub fn runs(&self) -> bool {
        self.trouble.is_none()
    }

    /// Paused where it is, even if it is still loading, and no next episode by itself.
    pub fn hold(&mut self, video: &mut Video) {
        video.set_paused(true);
        self.position.paused = true;
        self.controls.countdown.cancel();
        self.held = !video.has_picture();
    }
}
