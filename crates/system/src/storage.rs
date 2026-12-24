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

    /// The last reset left something behind; said once.
    pub fn take_reset_failure(&self) -> bool {
        fs::remove_file(self.data.join("reset-failed")).is_ok()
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
