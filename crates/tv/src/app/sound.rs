//! Follows the sound outputs: which there are, which is used, and tells the player.

use std::sync::Arc;
use std::time::Duration;

use fliks_system::audio;

use super::{App, with};
use crate::system::System;

impl App {
    /// Reads the outputs now, then whenever one comes or goes.
    pub fn watch_sound(&mut self) {
        let (sys, hdmi) = (self.cx.sys.clone(), self.screen.as_ref().and_then(fliks_screen::Screen::hdmi_port));
        let first = sys.outputs(hdmi);
        self.outputs_found(first.clone());
        std::thread::spawn(move || follow(sys, hdmi, first));
    }

    fn outputs_found(&mut self, outputs: Vec<audio::Output>) {
        if self.cx.sound.update(outputs, &self.cx.prefs.settings.sound) {
            self.apply_sound();
        }
    }

    pub fn apply_sound(&self) {
        if let Some(mix) = self.cx.sound.mix(&self.cx.prefs.settings.sound) {
            self.video.set_sound(&mix);
        }
    }
}

// ponytail: asked every second; BlueALSA's and udev's signals if it ever shows in top.
fn follow(sys: Arc<dyn System>, hdmi: Option<u32>, mut last: Vec<audio::Output>) {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let found = sys.outputs(hdmi);
        if found != last {
            last.clone_from(&found);
            let _ = slint::invoke_from_event_loop(move || with(|a| a.outputs_found(found)));
        }
    }
}
