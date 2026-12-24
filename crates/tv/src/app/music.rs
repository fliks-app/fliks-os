//! The music that plays while the pages are used, and its buttons, which work everywhere.

use std::time::Duration;

use fliks_core::focus::Key;
use fliks_core::music::player::{Music, News};
use fliks_core::music::queue::Queue;
use fliks_core::playback::{PlaybackError, Player};
use fliks_core::remote::Action;
use slint::{Timer, TimerMode};

use super::{App, with};

const TICK: Duration = Duration::from_millis(250);

/// What plays, and the clock that follows it.
pub struct Playing {
    pub music: Music,
    _timer: Timer,
}

impl App {
    pub fn play_music(&mut self, queue: Queue) {
        self.close_player();
        if let Some(playing) = &mut self.music {
            return playing.music.replace(&mut self.video, queue);
        }
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, TICK, || with(App::music_tick));
        let music = Music::start(self.cx.client.clone(), self.caps(), queue, self.status());
        self.music = Some(Playing { music, _timer: timer });
    }

    /// Silence now; the caller has the sessions released.
    pub fn take_music(&mut self) -> Option<Music> {
        let playing = self.music.take()?;
        self.video.stop();
        Some(playing.music)
    }

    pub fn end_music(&mut self) {
        if let Some(music) = self.take_music() {
            self.closing.push(std::thread::spawn(move || music.shutdown()));
        }
    }

    pub fn music_tick(&mut self) {
        let Some(playing) = &mut self.music else { return };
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

    /// A command of another app while no film plays.
    pub fn music_command(&mut self, action: Action) -> Result<(), &'static str> {
        let Some(Playing { music, .. }) = &mut self.music else { return Err("no_player") };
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

    /// Acts on a playback button while music is there; false for any other.
    pub fn music_key(&mut self, key: Key) -> bool {
        // On a keyboard page rewind and forward delete and add a space.
        let typing = matches!(key, Key::Rewind | Key::Forward) && self.typing();
        let Some(Playing { music, .. }) = self.music.as_mut().filter(|_| !typing) else { return false };
        match key {
            Key::PlayPause => music.toggle(&mut self.video),
            Key::Rewind => music.previous(&mut self.video),
            Key::Forward => drop(music.next(&mut self.video)),
            _ => return false,
        }
        self.music_tick();
        true
    }
}
