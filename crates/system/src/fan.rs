//! A fan on a pin of the board's header: the app only names the pin, `fliks-fan.service` hands it to the kernel.

use std::fs;
use std::io;
use std::path::PathBuf;

pub struct Fan {
    /// One `<GPIO>.dtbo` per pin that can take a fan; missing on a board without such a header.
    pub pins: PathBuf,
    /// The pin chosen, empty for none.
    pub file: PathBuf,
    /// The board's name, in its device tree.
    pub model: PathBuf,
}

/// Where a GPIO is on the 40-pin header, counted from 1; 0 if it is not on it.
pub fn place(gpio: u8) -> u8 {
    const GPIO: [u8; 40] = [
        0, 0, 2, 0, 3, 0, 4, 14, 0, 15, 17, 18, 27, 0, 22, 23, 0, 24, 10, 0, //
        9, 25, 11, 8, 0, 7, 0, 1, 5, 0, 6, 12, 13, 0, 19, 16, 26, 20, 0, 21,
    ];
    GPIO.iter().position(|&g| g == gpio && g != 0).map_or(0, |i| i as u8 + 1)
}

impl Default for Fan {
    fn default() -> Self {
        Self { pins: "/usr/lib/fliks-fan".into(), file: "/data/fliks/fan".into(), model: "/proc/device-tree/model".into() }
    }
}

impl Fan {
    /// GPIO numbers, in order.
    pub fn pins(&self) -> Vec<u8> {
        let files = fs::read_dir(&self.pins).into_iter().flatten().flatten();
        let mut pins: Vec<u8> = files.filter_map(|f| f.file_name().to_str()?.strip_suffix(".dtbo")?.parse().ok()).collect();
        pins.sort_unstable();
        pins
    }

    pub fn pin(&self) -> Option<u8> {
        fs::read_to_string(&self.file).ok()?.trim().parse().ok()
    }

    pub fn model(&self) -> String {
        fs::read_to_string(&self.model).unwrap_or_default().trim_end_matches('\0').into()
    }

    pub fn set(&self, pin: Option<u8>) -> io::Result<()> {
        fs::write(&self.file, pin.map_or(String::new(), |p| p.to_string()))
    }

    /// Asks `fliks-fan.service` to take the fan through its speeds once.
    pub fn test(&self) -> io::Result<()> {
        fs::write(self.file.with_file_name("fan-test"), "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pin_offered_has_its_place_on_the_header() {
        let places: std::collections::BTreeSet<u8> = (4..=27).map(place).collect();
        // Power, ground, and the four pins kept for HATs and I2C.
        let others = [1, 2, 3, 4, 5, 6, 9, 14, 17, 20, 25, 27, 28, 30, 34, 39];
        assert!(places.len() == 24 && !places.contains(&0) && others.iter().all(|p| !places.contains(p)));
        assert_eq!([4, 14, 18, 21].map(place), [7, 8, 12, 40]);
    }

    #[test]
    fn a_pin_is_kept_until_it_is_taken_back() {
        let dir = std::env::temp_dir().join(format!("fliks-fan-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["18.dtbo", "4.dtbo", "README"] {
            fs::write(dir.join(name), "").unwrap();
        }
        let fan = Fan { pins: dir.clone(), file: dir.join("fan"), model: dir.join("model") };
        assert_eq!((fan.pins(), fan.pin()), (vec![4, 18], None));
        fan.set(Some(18)).unwrap();
        assert_eq!(fan.pin(), Some(18));
        fan.set(None).unwrap();
        assert_eq!(fan.pin(), None);
        fs::remove_dir_all(dir).unwrap();
    }
}
