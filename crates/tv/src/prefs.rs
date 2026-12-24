//! What the user chose on this box, next to the session file.

use std::fs;
use std::io;
use std::path::PathBuf;

use fliks_system::audio;
use fliks_system::remotes::UserMaps;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
pub struct Settings {
    /// `fr` or `en`; the system's when never chosen.
    pub language: Option<String>,
    pub name: Option<String>,
    /// Percent.
    pub volume: Option<u8>,
    #[serde(default)]
    pub sound: audio::Choice,
}

pub struct Prefs {
    dir: PathBuf,
    product: String,
    pub settings: Settings,
}

impl Prefs {
    pub fn open(dir: PathBuf, product: &str) -> Self {
        let settings = load(&dir.join("settings.json"));
        Self { dir, product: product.into(), settings }
    }

    pub fn name(&self) -> &str {
        self.settings.name.as_deref().unwrap_or(&self.product)
    }

    pub fn french(&self) -> bool {
        match &self.settings.language {
            Some(language) => language == "fr",
            None => ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty()))
                .is_some_and(|v| v.starts_with("fr")),
        }
    }

    pub fn apply_language(&self) {
        // Only fails for a language that is not bundled.
        let _ = slint::select_bundled_translation(if self.french() { "fr" } else { "" });
    }

    pub fn save(&self) -> io::Result<()> {
        store(&self.dir.join("settings.json"), &self.settings)
    }

    pub fn maps(&self) -> UserMaps {
        load(&self.dir.join("remotes.json"))
    }

    pub fn save_maps(&self, maps: &UserMaps) -> io::Result<()> {
        store(&self.dir.join("remotes.json"), maps)
    }
}

fn load<T: DeserializeOwned + Default>(file: &std::path::Path) -> T {
    fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Written aside then renamed, so a power cut leaves the old file or the new one.
fn store(file: &std::path::Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, file)
}
