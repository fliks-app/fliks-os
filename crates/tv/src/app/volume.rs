//! The sound level: what the volume buttons do, and the popup that shows it.

use std::time::Duration;

use fliks_core::focus::Key;
use slint::{Timer, TimerMode};

use super::{App, with};
use crate::Ui;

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

/// What the box plays at: a level of its own under the TV's would be out of reach.
fn played(level: Level, tv_has_it: bool) -> Level {
    if tv_has_it { Level { value: 100, muted: false } } else { level }
}

pub struct Volume {
    level: Level,
    pub shown: bool,
    /// The TV has the level: the box plays in full.
    pub taken: bool,
    timer: Timer,
}

impl Volume {
    pub fn new() -> Self {
        Self { level: Level { value: 50, muted: false }, shown: false, taken: false, timer: Timer::default() }
    }

    pub fn level(&self) -> Level {
        self.level
    }

    pub fn render(&self, ui: &Ui) {
        ui.set_volume(self.level.value.into());
        ui.set_volume_muted(self.level.muted || self.level.value == 0);
        ui.set_volume_shown(self.shown);
    }
}

impl App {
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

    pub fn set_level(&mut self, level: Level) {
        (self.volume.level, self.volume.shown, self.volume.taken) = (level, true, false);
        self.cx.sound.set_volume(level.value, &mut self.cx.prefs.settings.sound);
        self.video.set_volume(level);
        self.volume.timer.start(TimerMode::SingleShot, SHOWN, || with(App::hide_volume));
    }

    /// Takes the level kept for the output in use.
    pub fn load_volume(&mut self) {
        let settings = &mut self.cx.prefs.settings;
        self.cx.sound.adopt_volume(&mut settings.volume, &mut settings.sound);
        self.volume.level.value = self.cx.sound.volume(&settings.sound);
        // A headset or a USB card has its own level.
        let tv = self.volume.taken && settings.power.tv_volume;
        let tv = tv && self.heard_on_tv();
        self.video.set_volume(played(self.volume.level, tv));
    }

    /// Saved here rather than at each press, to spare the card.
    fn hide_volume(&mut self) {
        self.volume.shown = false;
        if let Err(e) = self.cx.prefs.save() {
            eprintln!("volume not saved: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_plays_in_full_when_the_tv_has_the_level() {
        let kept = Level { value: 30, muted: true };
        assert_eq!(played(kept, true), Level { value: 100, muted: false });
        assert_eq!(played(kept, false), kept);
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
