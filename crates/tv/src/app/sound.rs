//! Follows the sound outputs: which there are, which is used, and tells the player.

use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::Duration;

use fliks_system::audio::{self, Update};

use super::{App, with};
use crate::system::System;

/// For what no signal tells: USB cards, the TV, a daemon that died.
const LOOK: Duration = Duration::from_secs(5);

impl App {
    /// Reads the outputs, then again whenever one comes or goes.
    pub fn watch_sound(&self) {
        let (sys, hdmi) = (self.cx.sys.clone(), self.screen.as_ref().and_then(fliks_screen::Screen::hdmi_port));
        thread::spawn(move || follow(sys, hdmi));
    }

    fn outputs_found(&mut self, outputs: Vec<audio::Output>) {
        let update = self.cx.sound.update(outputs, &self.cx.prefs.settings.sound);
        if update == Update::Same {
            return;
        }
        // Never carries on through the TV's speakers at night.
        if update == Update::HeadsetLost {
            self.pause();
        }
        self.apply_sound();
    }

    /// Also pauses what is still on its way.
    fn pause(&mut self) {
        if let Some(session) = &mut self.playing {
            session.hold(&mut self.video);
            self.player_tick();
        } else {
            self.pause_music();
        }
    }

    pub fn apply_sound(&mut self) {
        // The level first: the next output must not start at this one's.
        self.load_volume();
        if let Some(mix) = self.cx.sound.mix(&self.cx.prefs.settings.sound) {
            self.video.set_sound(&mix);
        }
    }
}

fn follow(sys: Arc<dyn System>, hdmi: Option<u32>) {
    let changes = sys.output_changes();
    let mut last = Vec::new();
    loop {
        let found = sys.outputs(hdmi);
        if found != last {
            let outputs = found.clone();
            // Refused until the event loop runs: told again at the next look.
            if slint::invoke_from_event_loop(move || with(|a| a.outputs_found(outputs))).is_ok() {
                last = found;
            }
        }
        let waited = changes.as_ref().map(|c| c.recv_timeout(LOOK));
        if matches!(waited, None | Some(Err(RecvTimeoutError::Disconnected))) {
            thread::sleep(LOOK);
        }
        changes.iter().for_each(|c| c.try_iter().for_each(drop));
    }
}
