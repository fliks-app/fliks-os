//! The sound level: what the volume buttons do, and the popup that shows it.

use std::time::Duration;

use fliks_core::focus::Key;
use slint::{Timer, TimerMode};

use super::standby::VolumeButtons;
use super::{App, with};
use crate::{Message, Sent, Ui};

const STEP: u8 = 5;
const SHOWN: Duration = Duration::from_millis(1800);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    /// Percent.
    pub value: u8,
    pub muted: bool,
}

impl Level {
    /// The level after `key`; `None` when it is no volume button.
    fn after(self, key: Key) -> Option<Self> {
        Some(match key {
            Key::VolumeUp => Self { value: (self.value + STEP).min(100), muted: false },
            Key::VolumeDown => Self { value: self.value.saturating_sub(STEP), muted: false },
            Key::Mute => Self { muted: !self.muted, ..self },
            _ => return None,
        })
    }
}

pub struct Volume {
    level: Level,
    pub shown: bool,
    /// The button the TV or its soundbar took: they do not say their level.
    sent: Option<Key>,
    /// The file that plays was loaded for a TV that has the level.
    full: bool,
    timer: Timer,
}

impl Volume {
    pub fn new() -> Self {
        Self { level: Level { value: 50, muted: false }, shown: false, sent: None, full: false, timer: Timer::default() }
    }

    pub fn level(&self) -> Level {
        self.level
    }

    /// Whether what plays has its level on the TV: ours changes nothing there.
    fn held_by_tv(&self, on_tv: bool) -> bool {
        self.full && on_tv
    }

    /// What mpv plays at: in full under a TV that has the level, ours would be out of reach there.
    fn played(&self, on_tv: bool) -> Level {
        if self.held_by_tv(on_tv) { Level { value: 100, muted: false } } else { self.level }
    }

    pub fn render(&self, ui: &Ui) {
        ui.set_volume(self.level.value.into());
        ui.set_volume_muted(self.level.muted || self.level.value == 0);
        ui.set_volume_sent(match self.sent {
            None => Sent::None,
            Some(Key::VolumeUp) => Sent::Up,
            Some(Key::VolumeDown) => Sent::Down,
            Some(_) => Sent::Mute,
        });
        ui.set_volume_shown(self.shown);
    }
}

impl App {
    pub fn tv_holds_volume(&self) -> bool {
        self.volume.held_by_tv(self.on_tv())
    }

    /// A headset or a USB card has its own level.
    fn on_tv(&self) -> bool {
        self.volume_buttons() != VolumeButtons::Box && self.heard_on_tv()
    }

    /// Acts on a volume button, wherever the user is; false for any other.
    pub fn volume_key(&mut self, key: Key) -> bool {
        let Some(level) = self.volume.level.after(key) else { return false };
        if !self.tv_volume(key) {
            self.box_volume(level);
        }
        true
    }

    pub(super) fn box_volume_key(&mut self, key: Key) {
        if let Some(level) = self.volume.level.after(key) {
            self.box_volume(level);
        }
    }

    fn box_volume(&mut self, level: Level) {
        self.set_level(level);
        self.report();
    }

    /// False when refused.
    pub fn set_level(&mut self, level: Level) -> bool {
        // A bar would move and the sound would not.
        if self.video.sends_sound_raw() {
            self.show_toast(Message::Amplifier);
            return false;
        }
        (self.volume.level, self.volume.sent, self.volume.full) = (level, None, false);
        self.cx.sound.set_volume(level.value, &mut self.cx.prefs.settings.sound);
        self.video.set_volume(level);
        self.show_volume();
        true
    }

    pub(super) fn show_volume_sent(&mut self, key: Key) {
        self.volume.sent = Some(key);
        self.show_volume();
    }

    fn show_volume(&mut self) {
        self.volume.shown = true;
        self.volume.timer.start(TimerMode::SingleShot, SHOWN, || with(App::hide_volume));
    }

    /// Takes the level kept for the output in use.
    pub fn load_volume(&mut self) {
        let settings = &mut self.cx.prefs.settings;
        self.cx.sound.adopt_volume(&mut settings.volume, &mut settings.sound);
        self.volume.level.value = self.cx.sound.volume(&settings.sound);
        self.video.set_volume(self.volume.played(self.on_tv()));
    }

    /// A file is about to load: the only time the level may jump to full.
    pub fn level_for_new_file(&mut self) {
        let by_remote = self.volume_buttons() == VolumeButtons::Nothing;
        self.volume.full = (by_remote || self.cx.prefs.settings.tv_takes_volume) && self.heard_on_tv();
        self.load_volume();
    }

    /// Kept for the files to come: what plays keeps its level.
    pub(super) fn keep_tv_takes_volume(&mut self, takes: bool) {
        if std::mem::replace(&mut self.cx.prefs.settings.tv_takes_volume, takes) != takes
            && let Err(e) = self.cx.prefs.save()
        {
            eprintln!("volume not saved: {e}");
        }
    }

    /// Saved here rather than at each press, to spare the card.
    fn hide_volume(&mut self) {
        self.volume.shown = false;
        if self.volume.sent.is_some() {
            return;
        }
        if let Err(e) = self.cx.prefs.save() {
            eprintln!("volume not saved: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tv_that_takes_the_volume_changes_nothing_until_the_next_file() {
        let (mut volume, full) = (Volume::new(), Level { value: 100, muted: false });
        let kept = volume.level;
        // Its answer only writes the setting, which what plays never reads.
        assert_eq!(volume.played(true), kept);
        assert!(!volume.held_by_tv(true), "a phone still has its slider");
        volume.full = true;
        assert!(volume.held_by_tv(true) && !volume.held_by_tv(false));
        assert_eq!(volume.played(true), full);
        assert_eq!(volume.played(false), kept, "a headset has its own level");
    }

    #[test]
    fn the_level_stays_in_range_and_a_change_ends_the_mute() {
        let at = |value, muted| Level { value, muted };
        assert_eq!(at(98, false).after(Key::VolumeUp), Some(at(100, false)));
        assert_eq!(at(3, true).after(Key::VolumeDown), Some(at(0, false)));
        assert_eq!(at(40, false).after(Key::Mute), Some(at(40, true)));
        assert_eq!(at(40, false).after(Key::Ok), None);
    }
}
