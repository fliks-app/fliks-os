//! Linux key codes to `Key`: the user's learnt buttons, then the exceptions of a model, then the common map.

use std::collections::BTreeMap;

use fliks_core::focus::Key;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceId {
    pub vendor: u16,
    pub product: u16,
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vendor, self.product)
    }
}

/// Fire TV Stick 4K remote.
const FIRE_TV: DeviceId = DeviceId { vendor: 0x0171, product: 0x043e };

pub fn is_known_remote(id: DeviceId) -> bool {
    id == FIRE_TV
}

fn exception(id: DeviceId, code: u16) -> Option<Key> {
    match (id, code) {
        // Its rewind and forward buttons send channel down and up.
        (FIRE_TV, 403) => Some(Key::Rewind),
        (FIRE_TV, 402) => Some(Key::Forward),
        _ => None,
    }
}

fn common(code: u16) -> Option<Key> {
    Some(match code {
        103 => Key::Up,
        108 => Key::Down,
        105 => Key::Left,
        106 => Key::Right,
        // Enter, keypad Enter, OK, Select
        28 | 96 | 352 | 353 => Key::Ok,
        // A gamepad's D-pad (also what its stick is told as), south, east and start buttons.
        544 => Key::Up,
        545 => Key::Down,
        546 => Key::Left,
        547 => Key::Right,
        304 => Key::Ok,
        305 => Key::Back,
        315 => Key::PlayPause,
        // Back, Escape, Backspace, Exit
        158 | 1 | 14 | 174 => Key::Back,
        // Home page, Home, CEC root menu
        172 | 102 | 618 => Key::Home,
        // Menu, Compose, context menu
        139 | 127 | 438 => Key::Menu,
        // Play/pause, Space
        164 | 57 => Key::PlayPause,
        // Play, Play CD
        207 | 200 => Key::Play,
        // Pause, Pause CD
        119 | 201 => Key::Pause,
        // Stop, Stop CD
        128 | 166 => Key::Stop,
        // Rewind, previous
        168 | 165 => Key::Rewind,
        // Fast forward, next
        208 | 163 => Key::Forward,
        115 => Key::VolumeUp,
        114 => Key::VolumeDown,
        113 => Key::Mute,
        // Guide, programme guide, TV
        362 | 365 | 377 => Key::Channels,
        // Power, the second power key, sleep
        116 | 356 | 142 => Key::Power,
        _ => return None,
    })
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Key")]
enum KeyName {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Home,
    Menu,
    PlayPause,
    Rewind,
    Forward,
    VolumeUp,
    VolumeDown,
    Mute,
    Power,
    Play,
    Pause,
    Stop,
    Channels,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Learnt(#[serde(with = "KeyName")] Key);

/// Buttons the user assigned, per `vendor:product`. Saved by the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMaps(BTreeMap<String, BTreeMap<u16, Learnt>>);

impl UserMaps {
    pub fn learn(&mut self, id: DeviceId, code: u16, key: Key) {
        self.0.entry(id.to_string()).or_default().insert(code, Learnt(key));
    }

    /// The codes of `id` that were taught `key`.
    pub fn taught(&self, id: DeviceId, key: Key) -> impl Iterator<Item = u16> {
        let codes = self.0.get(&id.to_string()).into_iter().flatten();
        codes.filter(move |(_, l)| l.0 == key).map(|(&code, _)| code)
    }

    /// Whether any remote, connected or not, was taught `key`.
    pub fn anyone_taught(&self, key: Key) -> bool {
        self.0.values().flat_map(BTreeMap::values).any(|l| l.0 == key)
    }

    pub fn reset(&mut self, id: DeviceId) {
        self.0.remove(&id.to_string());
    }

    pub fn key(&self, id: DeviceId, code: u16) -> Option<Key> {
        let learnt = self.0.get(&id.to_string()).and_then(|m| m.get(&code));
        learnt.map(|l| l.0).or_else(|| exception(id, code)).or_else(|| common(code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_button_of_the_fire_tv_remote() {
        use Key::*;
        let buttons = [103, 108, 105, 106, 96, 158, 172, 139, 164, 403, 402, 115, 114, 113, 362];
        let keys = [Up, Down, Left, Right, Ok, Back, Home, Menu, PlayPause, Rewind, Forward, VolumeUp, VolumeDown, Mute, Channels];
        assert_eq!(buttons.map(|code| UserMaps::default().key(FIRE_TV, code)), keys.map(Some));
    }

    #[test]
    fn a_tv_remote_tells_play_from_pause_and_stops() {
        let cec = DeviceId { vendor: 0, product: 0 };
        let codes = [200, 201, 164, 166];
        assert_eq!(codes.map(|c| UserMaps::default().key(cec, c)), [Key::Play, Key::Pause, Key::PlayPause, Key::Stop].map(Some));
    }

    #[test]
    fn learnt_then_model_then_common() {
        let other = DeviceId { vendor: 1, product: 2 };
        let mut maps = UserMaps::default();
        assert_eq!(maps.key(FIRE_TV, 403), Some(Key::Rewind));
        assert_eq!(maps.key(FIRE_TV, 402), Some(Key::Forward));
        assert_eq!(maps.key(FIRE_TV, 96), Some(Key::Ok));
        assert_eq!(maps.key(other, 403), None);
        maps.learn(FIRE_TV, 403, Key::Menu);
        maps.learn(other, 115, Key::PlayPause);
        let saved = serde_json::to_string(&maps).unwrap();
        let maps: UserMaps = serde_json::from_str(&saved).unwrap();
        assert_eq!(maps.key(FIRE_TV, 403), Some(Key::Menu));
        assert_eq!(maps.key(other, 115), Some(Key::PlayPause));
        let mut maps = maps;
        maps.reset(FIRE_TV);
        assert_eq!(maps.key(FIRE_TV, 403), Some(Key::Rewind));
    }
}
