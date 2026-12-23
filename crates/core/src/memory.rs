//! The audio and subtitle picks remembered per title.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picks {
    pub audio: Option<String>,
    pub subtitle: Option<String>,
}

/// `key` names the title on its server.
pub struct Memory {
    file: PathBuf,
    titles: BTreeMap<String, Picks>,
}

impl Memory {
    /// An unreadable file only loses what it remembered.
    pub fn open(file: PathBuf) -> Self {
        let titles = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, titles }
    }

    pub fn get(&self, key: &str) -> Picks {
        self.titles.get(key).cloned().unwrap_or_default()
    }

    pub fn change(&mut self, key: &str, change: impl FnOnce(&mut Picks)) -> io::Result<()> {
        change(self.titles.entry(key.into()).or_default());
        let tmp = self.file.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&self.titles)?)?;
        fs::rename(tmp, &self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_survives_a_restart() {
        let file = std::env::temp_dir().join(format!("fliks-memory-{}.json", std::process::id()));
        Memory::open(file.clone()).change("s#1", |p| p.audio = Some("fr:main:6".into())).unwrap();
        let memory = Memory::open(file.clone());
        assert_eq!(memory.get("s#1").audio.as_deref(), Some("fr:main:6"));
        assert_eq!(memory.get("s#2"), Picks::default());
        fs::remove_file(file).unwrap();
    }
}
