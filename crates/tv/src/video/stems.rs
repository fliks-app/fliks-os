//! The stems of a track, added to it as audio files and mixed by mpv, which keeps them in step.

use std::time::{Duration, Instant};

use fliks_core::karaoke::{self, Stems};
use fliks_screen::mpv::Mpv;

use super::{Entry, Video};

/// Stems that have not opened by then will not.
const GIVE_UP: Duration = Duration::from_secs(15);
const NAMES: [&str; 2] = ["fliks-music", "fliks-voice"];

/// What was done to one file of the playlist; another file starts without any.
pub struct Stemmed {
    entry: Entry,
    asked: Instant,
    ids: Option<(i64, i64)>,
    /// The voice's level while the stems play.
    level: Option<f32>,
}

#[derive(Debug, PartialEq)]
pub enum Mixed {
    /// The file or its stems are still opening, or the original plays.
    No,
    Yes,
    Failed,
}

/// The audio track added under `name`.
fn added(mpv: &Mpv, name: &str) -> Option<i64> {
    let count: usize = mpv.ask("track-list/count")?.parse().ok()?;
    (0..count).find_map(|i| {
        let get = |key: &str| mpv.ask(&format!("track-list/{i}/{key}"));
        (get("type")? == "audio" && get("title")? == name).then(|| get("id")?.parse().ok())?
    })
}

fn add(mpv: &Mpv, stems: &Stems) {
    // As for a subtitle: a file made to look like a playlist opens nothing.
    mpv.command(&["set", "access-references", "no"]);
    for (url, name) in [&stems.instrumental, &stems.vocals].into_iter().zip(NAMES) {
        mpv.command(&["audio-add", url, "auto", name]);
    }
}

/// `file-local`: the next file is not mixed.
fn set(mpv: &Mpv, graph: &str) {
    mpv.command(&["set", "file-local-options/lavfi-complex", graph]);
}

impl Video {
    /// The audio filter of the mix, while the stems of this file play.
    pub(super) fn blend(&self) -> Option<String> {
        self.stemmed.as_ref().filter(|s| s.entry == self.entry)?.level.map(karaoke::blend)
    }

    /// Plays the stems with the voice at the level given, or the file as it is. Called again until done.
    pub fn mix(&mut self, want: Option<(&Stems, f32)>) -> Mixed {
        if !self.ready {
            return Mixed::No;
        }
        let stemmed = self.stemmed.take().filter(|s| s.entry == self.entry);
        let Some((stems, level)) = want else {
            if let Some(mut was) = stemmed {
                let mixing = was.level.take().is_some();
                self.stemmed = Some(was);
                if mixing {
                    // The filter first: it takes the merged pair only.
                    self.filter();
                    set(&self.mpv, "");
                    self.mpv.command(&["set", "aid", "1"]);
                }
            }
            return Mixed::No;
        };
        let mut stemmed = stemmed.unwrap_or_else(|| {
            add(&self.mpv, stems);
            Stemmed { entry: self.entry, asked: Instant::now(), ids: None, level: None }
        });
        stemmed.ids = stemmed.ids.or_else(|| Some((added(&self.mpv, NAMES[0])?, added(&self.mpv, NAMES[1])?)));
        let mut changed = false;
        let mixed = match stemmed.ids {
            Some(ids) => {
                if stemmed.level.is_none() {
                    set(&self.mpv, &karaoke::merge(ids));
                }
                changed = stemmed.level.replace(level) != Some(level);
                Mixed::Yes
            }
            None if stemmed.asked.elapsed() > GIVE_UP => Mixed::Failed,
            None => Mixed::No,
        };
        self.stemmed = Some(stemmed);
        if changed {
            self.filter();
        }
        mixed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` of a square wave of `amplitude` as a 16-bit mono WAV.
    fn wave(amplitude: i16, hz: usize) -> Vec<u8> {
        const RATE: usize = 48_000;
        let samples: Vec<u8> =
            (0..RATE * 2).flat_map(|i| if (i * hz * 2 / RATE).is_multiple_of(2) { amplitude } else { -amplitude }.to_le_bytes()).collect();
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + samples.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data");
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(samples);
        wav
    }

    /// Two stems play as one, the voice at its last level: what mpv writes out is their sum.
    #[test]
    fn mpv_adds_the_voice_at_its_level() {
        let dir = std::env::temp_dir().join(format!("fliks-stems-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
        // The stems are at the same pitch and in step, so their levels add up.
        std::fs::write(file("song.wav"), wave(100, 440)).unwrap();
        std::fs::write(file("music.wav"), wave(8000, 440)).unwrap();
        std::fs::write(file("voice.wav"), wave(4000, 440)).unwrap();
        let out = file("out.pcm");
        let mpv = Mpv::new(&[
            ("config", "no"),
            ("vo", "null"),
            ("ao", "pcm"),
            ("ao-pcm-file", &out),
            ("ao-pcm-waveheader", "no"),
            ("audio-format", "s16"),
            ("audio-channels", "mono"),
            ("idle", "yes"),
        ])
        .unwrap();
        // CI's libmpv predates the index argument of the box's.
        let old = mpv.ask("mpv-version").is_some_and(|v| v.split('.').nth(1).is_some_and(|minor| minor < "38"));
        let mut load = vec!["loadfile".to_string(), file("song.wav"), "replace".into(), "-1".into(), "pause=yes".into()];
        if old {
            load.remove(3);
        }
        mpv.load(&load.iter().map(String::as_str).collect::<Vec<_>>());
        let wait = |until: &dyn Fn() -> bool| {
            for _ in 0..100 {
                mpv.drain();
                if until() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("mpv did not get there");
        };
        wait(&|| mpv.ask("track-list/count").is_some_and(|c| c == "1"));
        add(&mpv, &Stems { instrumental: file("music.wav"), vocals: file("voice.wav") });
        wait(&|| added(&mpv, NAMES[0]).is_some() && added(&mpv, NAMES[1]).is_some());
        let ids = (added(&mpv, NAMES[0]).unwrap(), added(&mpv, NAMES[1]).unwrap());
        let blend = |level| mpv.command(&["set", "af", &karaoke::blend(level)]);
        set(&mpv, &karaoke::merge(ids));
        blend(0.25);
        // Off and on again, another level, then a seek.
        mpv.command(&["set", "af", ""]);
        set(&mpv, "");
        set(&mpv, &karaoke::merge(ids));
        blend(0.25);
        blend(0.5);
        mpv.command(&["seek", "0", "absolute"]);
        mpv.command(&["set", "pause", "no"]);
        wait(&|| mpv.ask("idle-active").is_some_and(|v| v == "yes"));
        drop(mpv);
        let pcm = std::fs::read(&out).unwrap();
        let samples: Vec<i16> = pcm.as_chunks::<2>().0.iter().map(|s| i16::from_le_bytes([s[0], s[1]])).collect();
        let middle = &samples[samples.len() / 4..samples.len() * 3 / 4];
        let level = middle.iter().map(|s| f64::from(s.unsigned_abs())).sum::<f64>() / middle.len() as f64;
        assert!((level - 10000.0).abs() < 100.0, "the music whole and half of the voice: {level}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
