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

pub struct Volume {
    level: Level,
    pub shown: bool,
    timer: Timer,
}

impl Volume {
    pub fn new(saved: Option<u8>) -> Self {
        Self { level: Level { value: saved.unwrap_or(50).min(100), muted: false }, shown: false, timer: Timer::default() }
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
        self.set_level(level);
        self.report();
        true
    }

    pub fn set_level(&mut self, level: Level) {
        (self.volume.level, self.volume.shown) = (level, true);
        self.video.set_volume(level);
        self.volume.timer.start(TimerMode::SingleShot, SHOWN, || with(App::hide_volume));
    }

    /// Saved here rather than at each press, to spare the card.
    fn hide_volume(&mut self) {
        self.volume.shown = false;
        let value = Some(self.volume.level.value);
        if self.cx.prefs.settings.volume != value {
            self.cx.prefs.settings.volume = value;
            if let Err(e) = self.cx.prefs.save() {
                eprintln!("volume not saved: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_stays_in_range_and_a_change_ends_the_mute() {
        let at = |value, muted| Level { value, muted };
        assert_eq!(at(98, false).after(Key::VolumeUp), Some(at(100, false)));
        assert_eq!(at(3, true).after(Key::VolumeDown), Some(at(0, false)));
        assert_eq!(at(40, false).after(Key::Mute), Some(at(40, true)));
        assert_eq!(at(40, false).after(Key::Ok), None);
    }
}
