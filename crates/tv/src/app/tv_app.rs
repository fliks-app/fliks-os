//! An app of the TV, opened from here: the box's remote drives it until Home, or until the TV shows the box again.

use fliks_core::focus::Key;
use fliks_system::webos::{Problem, Relay};

use super::{App, with};

#[derive(Default)]
pub struct TvScreen {
    relay: Option<Relay>,
    /// Numbers the openings: what comes late is for one that is over.
    number: u64,
    opening: bool,
}

impl App {
    /// The TV shows one of its apps, driven from here.
    pub(super) fn on_tv_app(&self) -> bool {
        self.tv_screen.relay.is_some()
    }

    pub(super) fn open_tv_app(&mut self, id: String) {
        let Some(tv) = self.cx.prefs.settings.tv_apps.tv.clone() else { return };
        if std::mem::replace(&mut self.tv_screen.opening, true) {
            return;
        }
        self.tv_screen.number += 1;
        let (number, sys) = (self.tv_screen.number, self.cx.sys.clone());
        std::thread::spawn(move || {
            let ended = move || drop(slint::invoke_from_event_loop(move || with(|a| a.tv_app_ended(number))));
            let opened = sys.open_tv_app(&tv, &id, Box::new(ended));
            let _ = slint::invoke_from_event_loop(move || with(|a| a.tv_app_opened(number, opened)));
        });
        self.show_toast(9);
    }

    fn tv_app_opened(&mut self, number: u64, opened: Result<Relay, Problem>) {
        self.tv_screen.opening = false;
        match opened {
            Ok(_) if number != self.tv_screen.number => {}
            Ok(relay) => {
                self.cx.prefs.settings.tv_apps.tv = Some(relay.tv.clone());
                self.cx.save_prefs();
                self.tv_screen.relay = Some(relay);
                self.toast.1 = false;
            }
            Err(problem) => {
                eprintln!("TV app not opened: {problem:?}");
                self.show_toast(if problem == Problem::Refused { 11 } else { 10 });
            }
        }
    }

    fn tv_app_ended(&mut self, number: u64) {
        if number == self.tv_screen.number {
            self.leave_tv_app();
            // It may have ended before `tv_app_opened` heard of it.
            self.tv_screen.number += 1;
        }
    }

    /// The box is on screen again, or the TV is off.
    pub(super) fn leave_tv_app(&mut self) {
        if self.tv_screen.relay.take().is_some() {
            self.used();
        }
    }

    /// Sends a button to the app on the TV; false when none is there.
    pub(super) fn tv_app_key(&mut self, key: Key) -> bool {
        // While the TV still shows the box, its buttons are for the box.
        let Some(relay) = self.tv_screen.relay.take_if(|r| r.on_screen() || key == Key::Home) else { return false };
        self.used();
        match key {
            Key::Home => {
                relay.back();
                self.standby.cec.claim();
                return true;
            }
            Key::Power => {
                relay.turn_off();
                self.sleep();
                return true;
            }
            _ => self.tv_screen.relay = Some(relay),
        }
        match key {
            Key::VolumeUp | Key::VolumeDown | Key::Mute if self.tv_volume(key) => {}
            _ => self.press_on_tv(key),
        }
        true
    }

    pub(super) fn press_on_tv(&mut self, key: Key) {
        if let Some(relay) = &mut self.tv_screen.relay {
            relay.press(key);
        }
    }
}
