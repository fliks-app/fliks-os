//! Karaoke on the music: the stage is the karaoke page, and this keeps the player in step with it.

use fliks_core::karaoke::{Mix, Mode, Report, Stems};
use fliks_core::music::queue::Song;

use super::App;
use crate::pages::KaraokePage;
use crate::video::Mixed;
use crate::{Message, Screen, Transition};

/// What the stage knows of the stems of the song that plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Found {
    #[default]
    Unknown,
    /// The server is making them.
    Coming,
    Ready(Stems),
    /// There will be none: the original plays.
    Absent,
}

/// It ends with the music; the mix chosen stays until then.
#[derive(Default)]
pub struct Karaoke {
    pub mix: Mix,
    /// The song followed, and which of its starts; (0, 0) off the stage.
    on: (i64, u32),
    found: Found,
    /// The song is paused until its stems play.
    held: bool,
    /// It is held once at most: from there on, playing and pausing are the viewer's.
    waited: bool,
    /// The stems are heard.
    heard: bool,
    /// The last song added to the queue from the stage.
    added: Option<i64>,
    told: Report,
}

impl Karaoke {
    pub fn held(&self) -> bool {
        self.held
    }

    pub fn told(&self) -> Report {
        self.told
    }

    fn wants(&self) -> bool {
        self.mix.mode != Mode::Original
    }

    /// The stems are not moved: a song in another key (`keyed`) plays as released.
    fn mixes(&self, keyed: bool) -> bool {
        self.wants() && !keyed
    }

    /// `song` (its item and start) is the one on the stage, `paused` or not.
    fn follow(&mut self, song: (i64, u32), paused: bool) {
        if self.on == song {
            return;
        }
        // A song that starts on the stage opens paused; the one the stage opens on goes on.
        let held = self.on.0 != 0 && paused && self.wants();
        if self.on.0 != song.0 {
            self.found = Found::Unknown;
        }
        (self.on, self.held, self.waited, self.heard) = (song, held, held, false);
    }

    /// What the player plays: the stems at the voice's level, or the file.
    fn want(&self, keyed: bool) -> Option<(&Stems, f32)> {
        match &self.found {
            Found::Ready(stems) if self.mixes(keyed) => Some((stems, self.mix.voice())),
            _ => None,
        }
    }

    /// Takes in what the mix did; `Some` to pause or play the song.
    fn settle(&mut self, paused: bool, mixed: Mixed, keyed: bool) -> Option<bool> {
        self.heard = mixed == Mixed::Yes;
        if mixed == Mixed::Failed {
            self.found = Found::Absent;
        }
        if self.held {
            // Playing already: the viewer asked for it.
            let over = !paused || !self.mixes(keyed) || self.heard || self.found == Found::Absent;
            self.held = !over;
            return (over && paused).then_some(false);
        }
        if self.mixes(keyed) && self.found == Found::Coming && !paused && !self.waited {
            (self.held, self.waited) = (true, true);
            return Some(true);
        }
        None
    }

    /// The stage is gone; `true` when it held the song.
    fn leave(&mut self) -> bool {
        (self.on, self.found, self.waited, self.heard) = ((0, 0), Found::Unknown, false, false);
        std::mem::take(&mut self.held)
    }

    fn report(&self, stage: bool, pitch: i32) -> Report {
        // Available as soon as they exist, or a phone on Original could not leave it.
        let stems = matches!(self.found, Found::Ready(_)) && pitch == 0;
        Report { stage, mix: self.mix, stems, hold: self.held && self.found == Found::Coming, pitch }
    }
}

/// What the stage asks for.
pub enum Change {
    Mode(Mode),
    /// The voice's level, up or down.
    Step(bool),
    /// Semitones up or down from the key that plays.
    Key(i32),
    /// The stems of this track.
    Found(i64, Found),
    /// Behind the song that plays, after the ones added before.
    Add(Song),
}

impl App {
    pub fn on_stage(&self) -> bool {
        self.nav.any(|page| page.screen() == Screen::Karaoke)
    }

    pub fn karaoke(&mut self, change: Change) {
        let Some(playing) = &mut self.cx.music else { return };
        let karaoke = &mut playing.karaoke;
        match change {
            Change::Mode(mode) => karaoke.mix.mode = mode,
            Change::Step(up) => karaoke.mix.step(up),
            Change::Key(by) => {
                let pitch = playing.music.pitch() + by;
                playing.music.set_pitch(&mut self.video, pitch);
            }
            Change::Found(item, found) if item == playing.music.song().item => {
                karaoke.follow((item, playing.music.starts()), playing.music.position().paused);
                karaoke.found = found;
            }
            Change::Found(..) => {}
            Change::Add(song) => {
                karaoke.added = {
                    let after = karaoke.added;
                    playing.music.add(&mut self.video, song.clone(), after);
                    Some(song.item)
                };
                self.show_toast(Message::Queued);
            }
        }
        self.music_tick();
    }

    /// With each tick of the music: the player follows the stage, and the server hears of it.
    pub fn karaoke_sync(&mut self) {
        let staged = self.on_stage();
        let Some(playing) = &mut self.cx.music else {
            self.video.mix(None);
            return;
        };
        let (music, karaoke) = (&mut playing.music, &mut playing.karaoke);
        if staged {
            music.set_alone(&mut self.video, karaoke.wants());
            karaoke.follow((music.song().item, music.starts()), music.position().paused);
            let keyed = music.pitch() != 0;
            let mixed = self.video.mix(karaoke.want(keyed));
            if let Some(paused) = karaoke.settle(music.position().paused, mixed, keyed) {
                music.set_paused(&mut self.video, paused);
            }
        } else {
            // However it closed, the original plays again in its key, and a held song goes on.
            music.set_alone(&mut self.video, false);
            self.video.mix(None);
            let left = karaoke.on.0 != 0;
            if karaoke.leave() {
                music.set_paused(&mut self.video, false);
            }
            if left {
                music.set_pitch(&mut self.video, 0);
            }
        }
        let report = karaoke.report(staged, music.pitch());
        if report != karaoke.told {
            karaoke.told = report;
            self.report();
        }
    }

    /// The `karaoke` command of another app.
    pub(super) fn karaoke_command(
        &mut self,
        stage: Option<bool>,
        mode: Option<Mode>,
        level: Option<f32>,
        pitch: Option<i32>,
    ) -> Result<(), &'static str> {
        let Some(playing) = &mut self.cx.music else { return Err("no_player") };
        if playing.music.song().spoken {
            return Err("unsupported_action");
        }
        if let Some(mode) = mode {
            playing.karaoke.mix.mode = mode;
        }
        if let Some(level) = level {
            playing.karaoke.mix.set_level(level);
        }
        if let Some(pitch) = pitch {
            playing.music.set_pitch(&mut self.video, pitch);
        }
        match stage {
            Some(true) if !self.on_stage() => {
                self.bar = None;
                self.dismiss();
                self.open(Box::new(KaraokePage::default()), Transition::Forward);
            }
            Some(false) => {
                while self.on_stage() {
                    self.back();
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(song: i64) -> Karaoke {
        let mut karaoke = Karaoke::default();
        karaoke.follow((song, 0), false);
        karaoke
    }

    #[test]
    fn a_song_without_stems_waits_for_them_once() {
        let mut k = stage(1);
        assert_eq!(k.settle(false, Mixed::No, false), None, "not known yet: it plays on");
        k.found = Found::Coming;
        assert_eq!(k.settle(false, Mixed::No, false), Some(true));
        assert!(k.held() && k.report(true, 0).hold);
        assert_eq!(k.settle(true, Mixed::No, false), None);
        k.found = Found::Ready(Stems::default());
        assert_eq!(k.want(false).map(|(_, voice)| voice), Some(0.25));
        assert_eq!(k.settle(true, Mixed::No, false), None, "the stems are still opening");
        assert_eq!(k.settle(true, Mixed::Yes, false), Some(false));
        assert!(!k.held() && k.report(true, 0).stems);

        let mut k = stage(1);
        k.found = Found::Coming;
        k.settle(false, Mixed::No, false);
        assert_eq!(k.settle(false, Mixed::No, false), None, "the viewer played it");
        assert!(!k.held());
        assert_eq!(k.settle(false, Mixed::No, false), None, "and it is not held again");
    }

    #[test]
    fn a_song_that_starts_on_the_stage_plays_once_it_is_settled() {
        for (found, mixed) in [(Found::Ready(Stems::default()), Mixed::Yes), (Found::Absent, Mixed::No), (Found::Coming, Mixed::Failed)] {
            let mut k = stage(1);
            k.follow((2, 1), true);
            assert_eq!(k.settle(true, Mixed::No, false), None);
            k.found = found;
            assert_eq!(k.settle(true, mixed, false), Some(false));
        }
        let mut k = stage(1);
        k.follow((2, 1), true);
        k.mix.mode = Mode::Original;
        assert_eq!((k.settle(true, Mixed::No, false), k.want(false)), (Some(false), None), "the original waits for nothing");
    }

    #[test]
    fn leaving_the_stage_gives_a_held_song_back() {
        let mut k = stage(1);
        assert_eq!((k.leave(), k.on), (false, (0, 0)));
        k.follow((1, 1), true);
        assert!(!k.held(), "a song paused before the stage stays paused");
        k.found = Found::Coming;
        k.settle(false, Mixed::No, false);
        assert!(k.leave() && !k.held());
    }

    #[test]
    fn a_song_in_another_key_plays_as_released() {
        let mut k = stage(1);
        k.follow((2, 1), true);
        k.found = Found::Ready(Stems::default());
        assert_eq!((k.settle(true, Mixed::No, true), k.want(true)), (Some(false), None));
        assert_eq!(k.mix.mode, Mode::Guide, "the choice is kept for the next song");
    }

    #[test]
    fn a_song_started_again_plays_once_its_stems_are_back() {
        let mut k = stage(1);
        k.found = Found::Ready(Stems::default());
        k.settle(false, Mixed::Yes, false);
        k.follow((1, 1), true);
        assert!(k.held() && k.want(false).is_some(), "the stems are known, not yet on the new file");
        assert_eq!(k.settle(true, Mixed::No, false), None);
        assert_eq!(k.settle(true, Mixed::Yes, false), Some(false));
    }

    #[test]
    fn the_other_apps_can_leave_original() {
        let mut k = stage(1);
        k.found = Found::Ready(Stems::default());
        k.mix.mode = Mode::Original;
        k.settle(false, Mixed::No, false);
        assert!(k.report(true, 0).stems);
        assert!(!k.report(true, 2).stems, "none in another key");
    }
}
