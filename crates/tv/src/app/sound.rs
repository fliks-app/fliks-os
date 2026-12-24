//! Follows the sound outputs: which there are, which is used, and tells the player.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use fliks_system::audio::{self, Update};

use super::{App, with};
use crate::system::System;

/// For what no signal tells: USB cards, the TV, a daemon that died.
const LOOK: Duration = Duration::from_secs(5);

impl App {
    /// Reads the outputs, then again whenever one comes or goes.
    /// What is sent wakes it, with the HDMI port when a TV came.
    pub fn watch_sound(&self) -> Sender<Option<u32>> {
        let (sys, hdmi) = (self.cx.sys.clone(), self.cx.screen.as_ref().and_then(fliks_screen::Screen::hdmi_port));
        let (wake, woken) = mpsc::channel();
        let (bus, told) = (sys.clone(), wake.clone());
        thread::spawn(move || {
            for _ in bus.output_changes().into_iter().flatten() {
                if told.send(None).is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || follow(sys, hdmi, woken));
        wake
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
        self.pause_music();
        if let Some(session) = &mut self.playing {
            session.hold(&mut self.video);
            self.player_tick();
        }
    }

    /// A TV came, went or changed its mode.
    pub fn tv_changed(&mut self, display: fliks_screen::Display) {
        if !display.plugged {
            self.pause_tv_music();
        }
        self.video.display(display);
        // Music on a headset is left alone.
        if display.plugged && display.shown && self.heard_on_tv() {
            self.video.reload_sound();
        }
    }

    pub fn apply_sound(&mut self) {
        // The level first: the next output must not start at this one's.
        self.load_volume();
        if let Some(mix) = self.cx.sound.mix(&self.cx.prefs.settings.sound) {
            self.video.set_sound(mix);
        }
    }
}

fn follow(sys: Arc<dyn System>, mut hdmi: Option<u32>, woken: Receiver<Option<u32>>) {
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
        match woken.recv_timeout(LOOK) {
            Ok(port) => hdmi = port.or(hdmi),
            Err(RecvTimeoutError::Disconnected) => thread::sleep(LOOK),
            Err(RecvTimeoutError::Timeout) => {}
        }
        woken.try_iter().for_each(|port| hdmi = port.or(hdmi));
    }
}
