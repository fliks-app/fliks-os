//! Karaoke as the server gives it: the stems of a track, their mix, its words and its CD+G graphics.

pub mod cdg;
pub mod words;

use serde::Deserialize;

use crate::api::{Client, Error, Result};

/// How much of the voice `Guide` leaves, and the ends its level never reaches.
pub const GUIDE: f32 = 0.25;
const GUIDE_MIN: f32 = 0.05;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The track as it was released.
    Original,
    /// The voice, quietly.
    #[default]
    Guide,
    Instrumental,
}

impl Mode {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "original" => Some(Self::Original),
            "guide" => Some(Self::Guide),
            "instrumental" => Some(Self::Instrumental),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Guide => "guide",
            Self::Instrumental => "instrumental",
        }
    }
}

/// The mode chosen, and the level `Guide` plays the voice at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mix {
    pub mode: Mode,
    guide: f32,
}

impl Default for Mix {
    fn default() -> Self {
        Self { mode: Mode::default(), guide: GUIDE }
    }
}

impl Mix {
    /// How loud the voice plays, from 0 to 1.
    pub fn voice(self) -> f32 {
        match self.mode {
            Mode::Original => 1.0,
            Mode::Guide => self.guide,
            Mode::Instrumental => 0.0,
        }
    }

    /// The level another app asks: 0 is `Instrumental`; `Original` only keeps it for later.
    pub fn set_level(&mut self, level: f32) {
        self.guide = level.clamp(GUIDE_MIN, 1.0 - GUIDE_MIN);
        if self.mode != Mode::Original {
            self.mode = if level <= 0.0 { Mode::Instrumental } else { Mode::Guide };
        }
    }

    /// One press on the level: from where it plays, never past what `Guide` can.
    pub fn step(&mut self, up: bool) {
        let level = self.voice() + if up { 0.1 } else { -0.1 };
        (self.mode, self.guide) = (Mode::Guide, level.clamp(GUIDE_MIN, 1.0 - GUIDE_MIN));
    }
}

/// mpv's filter graph that puts the two stems side by side, music first; `ids` are their audio tracks.
pub fn merge((music, voice): (i64, i64)) -> String {
    let stereo = "aformat=channel_layouts=stereo";
    format!("[aid{music}]{stereo}[m];[aid{voice}]{stereo},apad[v];[m][v]amerge=inputs=2[ao]")
}

/// The audio filter that adds the voice of a merged pair, at `level`. Changing it does not seek.
pub fn blend(level: f32) -> String {
    let split = "asplit[a][b];[a]pan=stereo|c0=c0|c1=c1[m];[b]pan=stereo|c0=c2|c1=c3";
    format!("lavfi=[{split},volume={level:.2}[v];[m][v]amix=inputs=2:normalize=0]")
}

/// What the heartbeat says of karaoke on a music playback.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Report {
    pub stage: bool,
    pub mix: Mix,
    /// The stems are there: their mix can be chosen.
    pub stems: bool,
    /// The song waits for its stems.
    pub hold: bool,
    /// Semitones the song is moved by.
    pub pitch: i32,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Status {
    pub enabled: bool,
    /// The server can make the stems of a track.
    pub ready: bool,
    /// The server can play a track in another key.
    pub pitch_shift: bool,
}

/// The preparation of one track.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    /// `none`, `queued`, `running`, `ready` or `failed`.
    pub state: String,
    /// `separate`, `align` or `melody` while running.
    pub stage: Option<String>,
    /// Percent.
    pub progress: Option<f64>,
    pub file_id: i64,
    stems: Made,
    /// A `.cdg` file lies next to the audio.
    pub cdg: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Made {
    vocals: Option<serde::de::IgnoredAny>,
    instrumental: Option<serde::de::IgnoredAny>,
}

impl State {
    pub fn has_stems(&self) -> bool {
        self.stems.vocals.is_some() && self.stems.instrumental.is_some()
    }

    /// Something is on its way.
    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "running")
    }
}

/// `None` on a server that has no karaoke, or none turned on.
pub fn status(client: &Client) -> Option<Status> {
    client.get::<Status>("/api/karaoke/status").ok().filter(|s| s.enabled)
}

/// 404 for what is not a track.
pub fn state(client: &Client, item: i64) -> Result<State> {
    client.get(&format!("/api/items/{item}/karaoke"))
}

pub fn prepare(client: &Client, item: i64) -> Result<State> {
    client.post(&format!("/api/items/{item}/karaoke"), &serde_json::json!({}))
}

/// Whether the track can be sung: its stems are there or can be made, or it brings its own graphics.
pub fn offered(client: &Client, item: i64) -> bool {
    let Some(status) = status(client) else { return false };
    state(client, item).is_ok_and(|s| status.ready || s.has_stems() || s.cdg)
}

/// The two stems of a file, as the player reads them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stems {
    pub instrumental: String,
    pub vocals: String,
}

pub fn stems(client: &Client, file: i64) -> Result<Stems> {
    let token = crate::playback::stream_token(client, client.turn(), file).map_err(|_| Error::Offline("no stream token".into()))?;
    let server = client.player_server().ok_or(Error::SignedOut)?;
    let url = |kind: &str| format!("{server}/api/media-files/{file}/stems/{kind}?token={token}");
    Ok(Stems { instrumental: url("instrumental"), vocals: url("vocals") })
}

pub fn graphics(client: &Client, file: i64) -> Result<Vec<u8>> {
    client.bytes(&format!("/api/media-files/{file}/cdg"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_plays_the_voice_at_its_level() {
        let mut mix = Mix::default();
        assert_eq!((mix.mode, mix.voice()), (Mode::Guide, GUIDE));
        mix.mode = Mode::Instrumental;
        assert_eq!(mix.voice(), 0.0);
        mix.step(true);
        assert_eq!((mix.mode, mix.voice()), (Mode::Guide, 0.1));
        (0..20).for_each(|_| mix.step(true));
        assert_eq!(mix.voice(), 0.95, "Original has its own button");
        (0..20).for_each(|_| mix.step(false));
        assert_eq!(mix.voice(), GUIDE_MIN);
        mix.mode = Mode::Original;
        mix.step(false);
        assert_eq!((mix.mode, mix.voice()), (Mode::Guide, 0.9));
        mix.set_level(0.0);
        assert_eq!((mix.mode, mix.voice()), (Mode::Instrumental, 0.0));
        mix.mode = Mode::Original;
        mix.set_level(0.4);
        assert_eq!(mix.voice(), 1.0);
        mix.mode = Mode::Guide;
        assert_eq!(mix.voice(), 0.4);
    }

    #[test]
    fn stems_are_there_only_as_a_pair() {
        let read = |json| serde_json::from_str::<State>(json).unwrap();
        let both = r#"{"state":"running","stage":"align","fileId":4,"stems":{"vocals":{"size":1},"instrumental":{"size":1}}}"#;
        assert!(read(both).has_stems() && read(both).running());
        assert!(!read(r#"{"state":"none","fileId":4,"stems":{"vocals":{"size":1}}}"#).has_stems());
    }
}
