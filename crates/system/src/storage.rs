//! What the box keeps on `/data`: asking to reset it, and hearing that it is damaged.

use std::fs;
use std::io;
use std::path::PathBuf;

pub struct Storage {
    /// The app's folder, where it leaves its requests.
    pub data: PathBuf,
    /// Written when `/data` cannot be mounted: the box then runs from memory.
    pub state: PathBuf,
}

impl Default for Storage {
    fn default() -> Self {
        Self { data: "/data/fliks".into(), state: "/run/fliks-data.state".into() }
    }
}

impl Storage {
    fn says(&self, state: &str) -> bool {
        fs::read_to_string(&self.state).is_ok_and(|s| s.lines().any(|l| l == state))
    }

    pub fn damaged(&self) -> bool {
        self.says("state=damaged")
    }

    /// The card could not even be formatted.
    pub fn dead(&self) -> bool {
        self.says("state=replace")
    }

    pub fn cancel_reset(&self) {
        let _ = fs::remove_file(self.data.join("reset"));
    }

    /// The last reset left something behind, or never ran; said once.
    pub fn take_reset_failure(&self) -> bool {
        // The reset runs before the app: a request still there would erase the box at a later start, unasked.
        let unserved = fs::remove_file(self.data.join("reset")).is_ok();
        fs::remove_file(self.data.join("reset-failed")).is_ok() || unserved
    }

    /// Done by `fliks-reset.service` at the next start.
    pub fn reset(&self) -> io::Result<()> {
        fs::write(self.data.join("reset"), "")
    }

    /// Only ever on a damaged partition: `fliks-erase.service` formats it and restarts.
    pub fn erase(&self) -> io::Result<()> {
        fs::write(self.data.join("erase"), "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_that_never_ran_is_dropped_and_said_once() {
        let data = std::env::temp_dir().join(format!("fliks-storage-{}", std::process::id()));
        fs::create_dir_all(&data).unwrap();
        let storage = Storage { data: data.clone(), state: data.join("state") };
        storage.reset().unwrap();
        assert!(storage.take_reset_failure());
        assert!(!data.join("reset").exists() && !storage.take_reset_failure());
        fs::remove_dir_all(data).unwrap();
    }
}
