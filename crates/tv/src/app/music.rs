//! The music that plays while the pages are used, and its buttons, which work everywhere.

use std::time::Duration;

use fliks_core::focus::Key;
use fliks_core::music::player::{Music, News, Start};
use fliks_core::music::queue::{Queue, Song};
use fliks_core::party::drive::Wish;
use fliks_core::playback::{PlaybackError, Player};
use fliks_core::remote::{Action, Asked};
use fliks_core::spoken;
use slint::{ComponentHandle, Timer, TimerMode};

use super::karaoke::Karaoke;
use super::{App, with};
use crate::draw;
use crate::pages::{PlayingPage, Section};
use crate::{AppWindow, Failure, Message, NowData, Screen, Transition};

const TICK: Duration = Duration::from_millis(250);
const POPUP: Duration = Duration::from_millis(2200);

/// What plays, and the clock that follows it.
pub struct Playing {
    pub music: Music,
    /// The command that asked for it, until it is heard.
    asked: Option<Asked>,
    pub karaoke: Karaoke,
    _timer: Timer,
}

/// What a page asks of the music.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Do {
    Toggle,
    Next,
    Previous,
    /// Plays the song at this place of the queue.
    Go(usize),
    Seek(f64),
    /// By this many seconds.
    Jump(f64),
    /// The next speed of an episode or a book.
    Speed,
    /// The next choice of the sleep timer.
    Sleep,
    Shuffle,
    Repeat,
    /// Ends the music and forgets its queue.
    Stop,
}

/// What a playback button does to the music away from its page; `None` leaves the button to the page.
fn button(key: Key, typing: bool, paused: bool, page_plays: bool) -> Option<Do> {
    match key {
        // A keyboard has its own use for all three.
        _ if typing => None,
        Key::PlayPause if paused && page_plays => None,
        Key::PlayPause => Some(Do::Toggle),
        Key::Rewind => Some(Do::Previous),
        Key::Forward => Some(Do::Next),
        _ => None,
    }
}

/// The buttons that skip songs jump in an episode or a book.
fn skips(act: Do, spoken: bool) -> Do {
    match act {
        Do::Previous if spoken => Do::Jump(-spoken::BACK),
        Do::Next if spoken => Do::Jump(spoken::FORWARD),
        act => act,
    }
}

/// Whether a press on a song is on the one there, `now` as (song, paused): `Some(paused)` if so.
fn already(queue: &Queue, song: bool, now: Option<(i64, bool)>) -> Option<bool> {
    now.filter(|&(item, _)| song && item == queue.song().item).map(|(_, paused)| paused)
}

impl App {
    /// Plays the queue and shows it; `song` for a press on a song.
    pub fn listen(&mut self, queue: Option<Queue>, song: bool) {
        self.cx.sought.forget();
        let now = self.cx.music.as_ref().map(|p| (p.music.song().item, p.music.position().paused));
        if let Some(paused) = queue.as_ref().and_then(|q| already(q, song, now)) {
            if paused {
                self.act(Do::Toggle);
            }
            return self.show_playing();
        }
        let Some(mut queue) = queue else { return self.show_toast(Message::Failed) };
        // The choice to repeat stays.
        if let Some(playing) = self.cx.music.as_ref().filter(|p| !p.music.song().spoken) {
            queue.repeat = playing.music.queue().repeat;
        }
        // Whatever is asked to play meanwhile wins.
        let asked = self.cx.sought.mark();
        self.close_player_then(move |a| {
            if a.cx.sought.awaits(asked) {
                a.start_music(queue, Start::default(), None);
            }
        });
    }

    /// An episode or a book, shown as it plays.
    pub fn read(&mut self, song: Song, at: Option<f64>) {
        self.cx.sought.forget();
        let open = self.cx.music.as_ref().filter(|p| p.music.song().item == song.item && !p.music.stopped());
        let now = open.map(|p| p.music.position().paused);
        if let Some(paused) = now {
            if let Some(at) = at {
                self.act(Do::Seek(at));
            }
            if paused {
                self.act(Do::Toggle);
            }
            return self.show_playing();
        }
        let Some(queue) = Queue::new(vec![song], 0) else { return };
        let asked = self.cx.sought.mark();
        self.close_player_then(move |a| {
            if a.cx.sought.awaits(asked) {
                a.start_music(queue, Start { at, paused: false }, None);
            }
        });
    }

    /// `asked` is the command of another app this answers.
    pub(super) fn start_music(&mut self, queue: Queue, start: Start, asked: Option<Asked>) {
        let status = self.status();
        if let Some(playing) = &mut self.cx.music {
            playing.music.replace(&mut self.video, queue, start, status);
            self.cx.sought.give_up(std::mem::replace(&mut playing.asked, asked));
        } else {
            let timer = Timer::default();
            timer.start(TimerMode::Repeated, TICK, || with(App::music_tick));
            let music = Music::start(self.cx.client.clone(), self.caps(), queue, start, status);
            self.cx.music = Some(Playing { music, asked, karaoke: Karaoke::default(), _timer: timer });
        }
        let speed = self.cx.prefs.settings.listening_speed.unwrap_or(1.0);
        let speed = match &mut self.cx.music {
            Some(playing) if playing.music.song().spoken => {
                playing.music.set_rate(speed);
                speed
            }
            _ => 1.0,
        };
        self.video.set_speed(speed);
        // An episode or a book has no stage.
        while self.on_stage() && self.cx.song().is_some_and(|s| s.spoken) {
            self.back();
        }
        // Whatever played has stopped, and the new file is not loaded yet.
        self.level_for_new_file();
        self.report();
        self.show_playing();
    }

    pub fn show_playing(&mut self) {
        let Some(song) = self.cx.song().filter(|_| !self.on_playing() && !self.on_stage()) else { return };
        let page = Box::new(PlayingPage::new(song.cover.clone()));
        self.open(page, Transition::Fade);
    }

    fn on_playing(&self) -> bool {
        self.nav.top().is_some_and(|e| e.page.screen() == Screen::Playing)
    }

    /// Silence now; the caller has the sessions released.
    pub fn take_music(&mut self) -> Option<Music> {
        let playing = self.cx.music.take()?;
        self.cx.sought.give_up(playing.asked);
        self.nav.due_again(0);
        self.video.stop();
        self.video.set_speed(1.0);
        self.popup = false;
        self.video.mix(None);
        // The bar loses its sign.
        self.bar = self.bar.filter(|&s| s != Section::Playing);
        while self.on_playing() || self.on_stage() {
            self.back();
        }
        Some(playing.music)
    }

    pub fn end_music(&mut self) {
        self.cx.sought.forget();
        if let Some(music) = self.take_music() {
            self.closing.push(std::thread::spawn(move || music.shutdown()));
        }
        self.refuse_void();
    }

    pub fn music_tick(&mut self) {
        let Some(playing) = &mut self.cx.music else { return };
        let waiting = playing.music.waiting();
        let news = playing.music.tick(&mut self.video);
        // Home lists what was heard.
        if waiting && !playing.music.waiting() || news == Some(News::Song) {
            self.nav.due_again(0);
        }
        let asked = if playing.music.waiting() { None } else { playing.asked.take() };
        if let (Some(News::Failed(_)), Some(id)) = (&news, asked) {
            self.settle(id, Some("load_failed"));
        }
        self.karaoke_sync();
        match news {
            Some(News::Song) if self.party_has_music() => self.party_ended(),
            None | Some(News::Song) => {}
            Some(News::Superseded) => self.end_music(),
            Some(News::Failed(PlaybackError::SignedOut)) => self.expired(),
            Some(News::Failed(e)) => {
                eprintln!("music: {e:?}");
                self.show_toast(Message::Failed);
            }
        }
    }

    pub fn act(&mut self, act: Do) {
        if self.party_music(act) {
            return;
        }
        let Some(Playing { music, .. }) = &mut self.cx.music else { return };
        let player = &mut self.video;
        match act {
            Do::Toggle => music.toggle(player),
            Do::Next => drop(music.next(player)),
            Do::Previous => music.previous(player),
            Do::Go(at) => music.go(player, at),
            Do::Seek(to) => music.seek(player, to),
            Do::Jump(by) => music.jump(player, by),
            Do::Speed => {
                let speed = spoken::next_speed(music.rate());
                music.set_rate(speed);
                player.set_speed(speed);
                self.cx.prefs.settings.listening_speed = Some(speed);
                if let Err(e) = self.cx.prefs.save() {
                    eprintln!("settings: {e}");
                }
            }
            Do::Sleep => music.cycle_sleep(),
            Do::Shuffle => music.shuffle(player),
            Do::Repeat => music.cycle_repeat(player),
            Do::Stop => return self.end_music(),
        }
        self.music_tick();
    }

    /// A command of another app while no film plays.
    pub fn music_command(&mut self, action: Action) -> Result<(), &'static str> {
        if let Action::Karaoke { stage, mode, level, pitch } = action {
            return self.karaoke_command(stage, mode, level, pitch);
        }
        if self.party_has_music() {
            match action {
                Action::Play => self.party_wish(Wish::Play),
                Action::Pause => self.party_wish(Wish::Pause),
                Action::Toggle => self.party_wish(Wish::Toggle),
                Action::Seek(to) => self.party_wish(Wish::Seek(to)),
                Action::Next => drop(self.party_music(Do::Next)),
                _ => return Err("unsupported_action"),
            }
            return Ok(());
        }
        let Some(Playing { music, .. }) = &mut self.cx.music else { return Err("no_player") };
        match action {
            Action::Play => music.set_paused(&mut self.video, false),
            Action::Pause => music.set_paused(&mut self.video, true),
            Action::Toggle => music.toggle(&mut self.video),
            Action::Seek(to) => music.seek(&mut self.video, to),
            Action::Next => return music.next(&mut self.video).then_some(()).ok_or("no_next"),
            _ => return Err("unsupported_action"),
        }
        Ok(())
    }

    /// Play, Pause and Stop keys say what they want, on any page; false for any other.
    pub fn separate_key(&mut self, key: Key) -> bool {
        if self.playing.is_some() || self.cx.music.is_none() {
            return false;
        }
        match key {
            Key::Play => drop(self.music_command(Action::Play)),
            Key::Pause => drop(self.music_command(Action::Pause)),
            Key::Stop => self.end_music(),
            _ => return false,
        }
        self.music_tick();
        true
    }

    /// A headset's button on a sleeping box: it acts on the music there, and wakes nothing.
    pub fn headset_asleep(&mut self, key: Key) {
        // Nobody would hear it on a TV that is off, and its volume may be another's.
        if self.cx.music.is_none() || self.heard_on_tv() || self.separate_key(key) {
            return;
        }
        match button(key, false, false, false) {
            Some(act) => {
                let spoken = self.cx.song().is_some_and(|s| s.spoken);
                self.act(skips(act, spoken));
            }
            None => drop(self.volume_key(key)),
        }
    }

    /// Acts on a playback button while music is there; false for any other, and on the page of the music.
    pub fn music_key(&mut self, key: Key) -> bool {
        let Some(paused) = self.cx.music.as_ref().map(|m| m.music.position().paused) else { return false };
        // Their pages do it all themselves.
        if self.on_playing() || self.nav.top().is_some_and(|e| e.page.screen() == Screen::Karaoke) {
            return false;
        }
        let page_plays =
            self.bar.is_none() && self.confirm.is_none() && self.nav.top().is_some_and(|e| e.failure == Failure::None && e.page.plays());
        let Some(act) = button(key, self.typing(), paused, page_plays) else { return false };
        let spoken = self.cx.song().is_some_and(|s| s.spoken);
        self.act(skips(act, spoken));
        self.popup = true;
        self.popup_timer.start(TimerMode::SingleShot, POPUP, || with(|a| a.popup = false));
        true
    }

    /// The sign in the top bar and what the buttons did.
    pub(super) fn render_music(&mut self, window: &AppWindow) {
        let data = window.global::<NowData>();
        data.set_there(self.cx.music.is_some());
        data.set_sign_focused(self.bar == Some(Section::Playing));
        data.set_popup(self.popup);
        // What it showed stays while it fades.
        let Some(Playing { music, .. }) = &self.cx.music else { return };
        let song = music.song();
        let (cover, loaded) = draw::ready(&mut self.cx.images, song.cover.as_deref().map(|url| draw::cover(url, 72, 12)));
        data.set_title(song.title.as_str().into());
        data.set_by(song.by.as_str().into());
        data.set_cover(cover);
        data.set_loaded(loaded);
        data.set_paused(music.position().paused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_on_the_song_that_plays_only_shows_it() {
        let songs = [7, 8].map(|item| Song { item, ..Song::default() });
        let queue = |at| Queue::new(songs.to_vec(), at).unwrap();
        assert_eq!(already(&queue(0), true, Some((7, false))), Some(false), "playing: left alone");
        assert_eq!(already(&queue(0), true, Some((7, true))), Some(true), "paused: goes on");
        assert_eq!(already(&queue(1), true, Some((7, false))), None, "another song");
        assert_eq!(already(&queue(0), false, Some((7, false))), None, "Play on its album starts it");
        assert_eq!(already(&queue(0), true, None), None);
    }

    #[test]
    fn play_pauses_the_music_before_it_serves_the_page() {
        let play = |paused, page_plays| button(Key::PlayPause, false, paused, page_plays);
        assert_eq!(play(false, true), Some(Do::Toggle));
        assert_eq!(play(true, true), None, "the page has a use for it");
        assert_eq!(play(true, false), Some(Do::Toggle));
    }

    #[test]
    fn the_skip_buttons_jump_in_a_book() {
        assert_eq!(skips(Do::Next, true), Do::Jump(30.0));
        assert_eq!(skips(Do::Previous, true), Do::Jump(-15.0));
        assert_eq!((skips(Do::Next, false), skips(Do::Toggle, true)), (Do::Next, Do::Toggle));
    }

    #[test]
    fn a_keyboard_keeps_the_playback_buttons() {
        for key in [Key::PlayPause, Key::Rewind, Key::Forward] {
            assert_eq!(button(key, true, false, false), None);
            assert!(button(key, false, true, false).is_some());
        }
        assert_eq!(button(Key::Ok, false, false, false), None);
    }
}
