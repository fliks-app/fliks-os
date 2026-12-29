//! An app or a channel of the TV, opened from here: the box's remote drives it until Home, or until the TV shows the box again.

use fliks_core::focus::Key;
use fliks_system::cec::Tuner;
use fliks_system::tvs::{HomeButton, LAST, Offer, Problem, Relay, Tv};

use super::standby::VolumeButtons;
use super::{App, with};
use crate::Message;

#[derive(Default)]
pub struct TvScreen {
    relay: Option<Relay>,
    /// Numbers the openings: what comes late is for one that is over.
    number: u64,
    opening: bool,
    /// The TV whose own Home button is listened to.
    home: Option<(Tv, Option<HomeButton>)>,
}

impl App {
    /// The TV shows one of its apps, driven from here.
    pub(super) fn on_tv_app(&self) -> bool {
        self.tv_screen.relay.as_ref().is_some_and(Relay::on_screen)
    }

    pub(super) fn open_tv_app(&mut self, offer: Offer, id: String) {
        let Some(tv) = self.cx.prefs.settings.tv(offer).cloned() else { return self.show_toast(Message::TvRefused) };
        if std::mem::replace(&mut self.tv_screen.opening, true) {
            return;
        }
        self.drop_tv_app();
        let (number, sys) = (self.tv_screen.number, self.cx.sys.clone());
        std::thread::spawn(move || {
            let ended = move || drop(slint::invoke_from_event_loop(move || with(|a| a.tv_app_ended(number))));
            let opened = sys.open_tv_app(&tv, &id, Box::new(ended));
            let _ = slint::invoke_from_event_loop(move || with(|a| a.tv_app_opened(number, opened)));
        });
        self.show_toast(Message::TvOpening);
    }

    /// Opens a tile of the TV's channels, or the last one watched; nothing where the home page has none.
    pub(super) fn open_channel(&mut self, id: String) {
        if self.cx.tv_tiles(Offer::Channels).is_empty() {
            return;
        }
        match self.cx.channels().filter(|_| self.cx.prefs.settings.fire_tv.tv.is_none()) {
            Some(way) => self.show_channels(way),
            None => self.open_tv_app(Offer::Channels, id),
        }
    }

    /// Has a TV known only over HDMI show its own channels; Home brings it back.
    fn show_channels(&mut self, way: Tuner) {
        self.drop_tv_app();
        let cec = self.cx.cec.clone();
        std::thread::spawn(move || {
            if !cec.tuner(way) {
                let _ = slint::invoke_from_event_loop(|| with(|a| a.show_toast(Message::TvSilent)));
            }
        });
        self.show_toast(Message::TvOpening);
    }

    fn tv_app_opened(&mut self, number: u64, opened: Result<Relay, Problem>) {
        self.tv_screen.opening = false;
        match opened {
            Ok(_) if number != self.tv_screen.number => {}
            Ok(relay) => {
                self.cx.prefs.settings.keep_tv(relay.tv.clone());
                self.cx.save_prefs();
                self.tv_screen.relay = Some(relay);
                self.toast.1 = false;
            }
            Err(problem) => {
                eprintln!("TV app not opened: {problem:?}");
                self.show_toast(match problem {
                    Problem::Refused => Message::TvRefused,
                    Problem::Unreachable => Message::TvSilent,
                    Problem::Closed => Message::TvClosed,
                    Problem::Failed | Problem::Unsupported => Message::Failed,
                });
            }
        }
    }

    fn tv_app_ended(&mut self, number: u64) {
        if number == self.tv_screen.number {
            self.used();
            self.drop_tv_app();
        }
    }

    /// Listens to the Home button of the TV's own remote while it is to bring the box back.
    pub(super) fn follow_tv_home(&mut self) {
        let settings = &self.cx.prefs.settings;
        let tv = settings.fire_tv.tv.as_ref().filter(|_| settings.power.tv_home && !self.asleep());
        if self.tv_screen.home.as_ref().map(|(tv, _)| tv) == tv {
            return;
        }
        self.tv_screen.home = tv.cloned().map(|tv| {
            let pressed = || drop(slint::invoke_from_event_loop(|| with(App::tv_home_pressed)));
            let button = self.cx.sys.tv_home_button(&tv, Box::new(pressed));
            (tv, button)
        });
    }

    /// Does what Home does on the box's own remote.
    fn tv_home_pressed(&mut self) {
        // Pressed just before the box slept or the setting was turned off.
        if self.tv_screen.home.is_some() && !self.asleep() {
            if !self.on_tv_app() {
                self.drop_tv_app();
                self.cx.cec.claim();
            }
            self.key(Key::Home);
        }
    }

    /// The TV said over HDMI that it shows the box.
    pub(super) fn tv_shows_box(&mut self) {
        if self.tv_screen.relay.as_ref().is_some_and(Relay::shows_box) {
            self.drop_tv_app();
        }
    }

    /// Lets go of the app on the TV, and of the one being opened.
    pub(super) fn drop_tv_app(&mut self) {
        self.tv_screen.number += 1;
        self.tv_screen.relay = None;
    }

    /// Has the TV show the box again, when one of its apps is there.
    pub(super) fn back_from_tv_app(&mut self) {
        if let Some(relay) = self.tv_screen.relay.take() {
            relay.back();
            self.cx.cec.claim();
        }
    }

    /// Sends a button to the app on the TV; false when none is there.
    pub(super) fn tv_app_key(&mut self, key: Key) -> bool {
        // While the TV still shows the box, its buttons are for the box.
        if !self.on_tv_app() {
            return false;
        }
        self.used();
        match key {
            Key::Home => self.back_from_tv_app(),
            Key::Power => {
                let off = self.cx.prefs.settings.power.wake_tv;
                self.tv_screen.relay.take().filter(|_| off).into_iter().for_each(Relay::turn_off);
                self.sleep();
            }
            Key::VolumeUp | Key::VolumeDown | Key::Mute if self.volume_buttons() != VolumeButtons::Tv || self.tv_volume(key) => {}
            Key::Channels => self.open_channel(LAST.into()),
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
