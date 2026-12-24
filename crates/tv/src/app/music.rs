//! The music that plays while the pages are used, and its buttons, which work everywhere.

use std::time::Duration;

use fliks_core::focus::Key;
use fliks_core::music::player::{Music, News};
use fliks_core::music::queue::Queue;
use fliks_core::playback::{PlaybackError, Player};
use fliks_core::remote::Action;
use slint::{ComponentHandle, Timer, TimerMode};

use super::{App, with};
use crate::draw;
use crate::pages::{PlayingPage, Section};
use crate::{AppWindow, NowData, Screen, Transition};

const TICK: Duration = Duration::from_millis(250);
const POPUP: Duration = Duration::from_millis(2200);

/// What plays, and the clock that follows it.
pub struct Playing {
    pub music: Music,
    _timer: Timer,
}

/// What a page asks of the music.
#[derive(Clone, Copy, Debug)]
pub enum Do {
    Toggle,
    Next,
    Previous,
    /// Plays the song at this place of the queue.
    Go(usize),
    Seek(f64),
    Shuffle,
    Repeat,
}

impl App {
    /// Plays the queue and shows it.
    pub fn listen(&mut self, queue: Option<Queue>) {
        let Some(queue) = queue else { return self.show_toast(2) };
        self.close_player();
        if let Some(playing) = &mut self.cx.music {
            playing.music.replace(&mut self.video, queue);
        } else {
            let timer = Timer::default();
            timer.start(TimerMode::Repeated, TICK, || with(App::music_tick));
            let music = Music::start(self.cx.client.clone(), self.caps(), queue, self.status());
            self.cx.music = Some(Playing { music, _timer: timer });
        }
        self.show_playing();
    }

    pub fn show_playing(&mut self) {
        let Some(song) = self.cx.song().filter(|_| !self.on_playing()) else { return };
        let page = Box::new(PlayingPage::new(song.cover.clone()));
        self.bar = None;
        self.open(page, Transition::Fade);
    }

    fn on_playing(&self) -> bool {
        self.nav.top().is_some_and(|e| e.page.screen() == Screen::Playing)
    }

    /// Silence now; the caller has the sessions released.
    pub fn take_music(&mut self) -> Option<Music> {
        let playing = self.cx.music.take()?;
        self.video.stop();
        self.popup = false;
        // The bar loses its sign.
        self.bar = self.bar.filter(|&s| s != Section::Playing);
        if self.on_playing() {
            self.back();
        }
        Some(playing.music)
    }

    pub fn end_music(&mut self) {
        if let Some(music) = self.take_music() {
            self.closing.push(std::thread::spawn(move || music.shutdown()));
        }
    }

    pub fn music_tick(&mut self) {
        let Some(playing) = &mut self.cx.music else { return };
        match playing.music.tick(&mut self.video) {
            None | Some(News::Song) => {}
            Some(News::Superseded) => self.end_music(),
            Some(News::Failed(PlaybackError::SignedOut)) => self.go_code(),
            Some(News::Failed(e)) => {
                eprintln!("music: {e:?}");
                self.show_toast(2);
            }
        }
    }

    pub fn act(&mut self, act: Do) {
        let Some(Playing { music, .. }) = &mut self.cx.music else { return };
        let player = &mut self.video;
        match act {
            Do::Toggle => music.toggle(player),
            Do::Next => drop(music.next(player)),
            Do::Previous => music.previous(player),
            Do::Go(at) => music.go(player, at),
            Do::Seek(to) => music.seek(player, to),
            Do::Shuffle => music.shuffle(player),
            Do::Repeat => music.cycle_repeat(player),
        }
        self.music_tick();
    }

    /// A command of another app while no film plays.
    pub fn music_command(&mut self, action: Action) -> Result<(), &'static str> {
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

    /// Acts on a playback button while music is there; false for any other, and on the page of the music.
    pub fn music_key(&mut self, key: Key) -> bool {
        let act = match key {
            Key::PlayPause => Do::Toggle,
            // On a keyboard page rewind and forward delete and add a space.
            Key::Rewind | Key::Forward if self.typing() => return false,
            Key::Rewind => Do::Previous,
            Key::Forward => Do::Next,
            _ => return false,
        };
        if self.cx.music.is_none() || self.on_playing() {
            return false;
        }
        self.act(act);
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
