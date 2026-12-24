//! What the user chose on this box, next to the session file.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

use fliks_core::tracks;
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
    /// What the web client keeps in the browser; the server stores none of it.
    #[serde(default)]
    pub playback: Playback,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Playback {
    /// Preferred languages, by [`fliks_core::api::Client::account`].
    pub languages: BTreeMap<String, tracks::Prefs>,
    pub subtitles: SubtitleStyle,
}

/// Places in the tables below.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubtitleStyle {
    pub size: usize,
    pub color: usize,
    pub background: usize,
    /// Percent of the picture under the text.
    pub margin: u32,
}

impl Default for SubtitleStyle {
    /// The web client's on a TV.
    fn default() -> Self {
        Self { size: 4, color: 0, background: 0, margin: 5 }
    }
}

pub const SIZES: [f32; 5] = [0.7, 0.85, 1.0, 1.15, 1.3];
pub const COLORS: [&str; 4] = ["#FFFFFF", "#FFFF00", "#00FF00", "#00FFFF"];
pub const BACKGROUNDS: [&str; 3] = ["", "#80000000", "#E6000000"];
pub const MARGIN_MAX: u32 = 20;

impl SubtitleStyle {
    /// The desktop client's mpv properties, sticky: every one is restated. `sub-scale` stays at 1, as it
    /// would also resize picture subtitles and styled ASS.
    pub fn properties(&self) -> Vec<(&'static str, String)> {
        let boxed = BACKGROUNDS.get(self.background).filter(|b| !b.is_empty());
        let color = COLORS.get(self.color).unwrap_or(&COLORS[0]);
        vec![
            ("sub-font-size", (26.0 * SIZES.get(self.size).unwrap_or(&1.0)).round().to_string()),
            ("sub-color", (*color).into()),
            ("sub-border-style", if boxed.is_some() { "background-box" } else { "outline-and-shadow" }.into()),
            ("sub-back-color", boxed.map_or("#00000000", |b| b).into()),
            ("sub-outline-size", "0.5".into()),
            ("sub-outline-color", "#AA000000".into()),
            ("sub-shadow-offset", "0".into()),
            ("sub-blur", "1".into()),
        ]
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_settings_file_keeps_the_tv_subtitles() {
        let settings: Settings = serde_json::from_str(r#"{"volume":50}"#).unwrap();
        assert_eq!(settings.playback.subtitles, SubtitleStyle::default());
        let style = SubtitleStyle { background: 1, margin: 10, ..Default::default() };
        let props = style.properties();
        assert!(props.contains(&("sub-font-size", "34".into())));
        assert!(!props.iter().any(|p| p.0 == "sub-scale" || p.0 == "sub-pos"));
        assert!(props.contains(&("sub-border-style", "background-box".into())));
    }
}
