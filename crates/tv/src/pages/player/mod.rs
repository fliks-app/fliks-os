//! The player over the pages: one title at a time, from its session to its way out.

mod app;
mod controls;
mod hold;
mod preview;
mod stats;
mod view;

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fliks_core::api::Client;
use fliks_core::focus::Key;
use fliks_core::memory::{Memory, Picks};
use fliks_core::models::Media;
use fliks_core::playback::{Notice, Playback, PlaybackError, Player, Position, Request, Status};
use fliks_core::profile::DeviceCaps;
use fliks_core::remote::{self, Load};
use fliks_core::tracks::{Prefs, remembered_audio, remembered_subtitle};
use slint::{Timer, VecModel};

use crate::video::Video;
use crate::{PlayerChoice, StatLine};
use controls::{Action, Context, Controls, Menu};
use preview::Sheet;

/// What to play: a film, or an episode of a series.
#[derive(Clone, Copy, PartialEq)]
pub struct Target {
    pub media: i64,
    pub episode: Option<i64>,
}

/// What the app has to do after a key or a tick.
pub enum Leave {
    Close,
    Next(Target),
    SignIn,
}

/// Why nothing plays.
pub enum Trouble {
    Failed(PlaybackError),
    Superseded,
}

/// Without a marker, the credits are the last seconds.
const CREDITS: f64 = 30.0;

/// How often the statistics are read.
const STATS: Duration = Duration::from_secs(1);

pub struct Session {
    /// Tells a late answer from the current player.
    pub id: u64,
    pub target: Target,
    /// The command that asked for it, until the picture shows.
    asked: Option<String>,
    /// `None` while the previous session is being released.
    playback: Option<Playback>,
    quality: Option<String>,
    /// Name, year and episodes, for the overlay.
    pub title: Option<Media>,
    controls: Controls,
    trouble: Option<Trouble>,
    trouble_focus: usize,
    sheet: Option<Sheet>,
    sheet_file: i64,
    /// Another quality was asked for and its load has not come yet.
    reopening: bool,
    /// Waiting for the server to answer again.
    reconnecting: bool,
    position: Position,
    ticked: Instant,
    pub timer: Timer,
    pub picture_since: Option<Instant>,
    /// The pages' pictures are dropped.
    pub released: bool,
    /// Standby came while loading.
    held: bool,
    rows: Rc<VecModel<PlayerChoice>>,
    /// When the statistics were last read; `None` while they are hidden.
    pub stats: Option<Instant>,
    stat_lines: Rc<VecModel<StatLine>>,
    /// Tenths of a second the subtitles are moved by.
    delay: i32,
}

impl Session {
    pub fn new(id: u64, target: Target) -> Self {
        Self {
            id,
            target,
            asked: None,
            playback: None,
            quality: None,
            title: None,
            controls: Controls::default(),
            trouble: None,
            trouble_focus: 0,
            sheet: None,
            sheet_file: 0,
            reopening: false,
            reconnecting: false,
            position: Position::default(),
            ticked: Instant::now(),
            timer: Timer::default(),
            picture_since: None,
            released: false,
            held: false,
            rows: Rc::default(),
            stats: None,
            stat_lines: Rc::default(),
            delay: 0,
        }
    }

    /// `asked` is the command of another app this answers.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        client: Arc<Client>,
        caps: DeviceCaps,
        prefs: Prefs,
        memory: &Memory,
        status: Status,
        asked: Option<String>,
        load: Load,
    ) {
        let Picks { audio, subtitle } = memory.get(&key(&client, self.target.media));
        self.asked = asked;
        let request = Request {
            media_id: self.target.media,
            episode_id: self.target.episode,
            start_at: load.at,
            file_id: load.file,
            paused: load.paused,
            audio: load.audio,
            subtitle: load.subtitle,
            status,
            prefs,
            quality: self.quality.clone(),
            saved_audio: audio,
            saved_subtitle: subtitle,
        };
        self.trouble = None;
        self.playback = Some(Playback::start(client, caps, request));
    }

    pub fn report(&self, status: Status) {
        self.playback.iter().for_each(|p| p.report(status.clone()));
    }

    pub fn taken_over(&self, sid: &str) {
        self.playback.iter().for_each(|p| p.taken_over(sid.into()));
    }

    /// The command whose title cannot be played.
    pub fn unanswered(&mut self) -> Option<String> {
        if self.trouble.is_some() { self.asked.take() } else { None }
    }

    pub fn take(&mut self) -> Option<Playback> {
        self.playback.take()
    }

    fn failed(&mut self, trouble: Trouble) {
        self.controls.hide();
        self.trouble_focus = 0;
        self.trouble = Some(trouble);
    }

    fn next(&self) -> Option<Target> {
        let next = self.playback.as_ref()?.info().next.as_ref()?;
        Some(Target { media: self.target.media, episode: Some(next.episode_id) })
    }

    fn context(&self) -> Context {
        let info = self.playback.as_ref().map(Playback::info);
        let at = self.position.seconds;
        Context {
            position: at,
            duration: match self.position.duration {
                d if d > 0.0 => d,
                _ => info.map_or(0.0, |i| i.duration),
            },
            skip: self.picture_since.is_some()
                && info.and_then(|i| i.markers.intro).is_some_and(|m| at >= m.start_seconds && at < m.end_seconds),
        }
    }

    /// Moves events between the player and the session, and lets time pass.
    pub fn tick(&mut self, video: &mut Video, sheet_wanted: &mut Option<i64>) -> Option<Leave> {
        let now = Instant::now();
        let elapsed = now - std::mem::replace(&mut self.ticked, now);
        let playback = self.playback.as_mut()?;
        let mut ended = false;
        let notices = playback.sync(video);
        let file = playback.info().file_id;
        for notice in notices {
            match notice {
                Notice::Loading => {
                    (self.reopening, self.reconnecting) = (false, false);
                    if file != self.sheet_file {
                        (self.sheet, self.sheet_file) = (None, file);
                        *sheet_wanted = Some(file);
                    }
                }
                Notice::Ended => ended = true,
                Notice::Reconnecting => self.reconnecting = true,
                Notice::Failed(PlaybackError::SignedOut) => return Some(Leave::SignIn),
                Notice::Failed(e) => self.failed(Trouble::Failed(e)),
                Notice::Superseded => self.failed(Trouble::Superseded),
            }
        }
        if ended {
            return Some(match self.next().filter(|_| !self.controls.countdown.cancelled()) {
                Some(next) => Leave::Next(next),
                None => Leave::Close,
            });
        }
        if !video.has_picture() || self.trouble.is_some() {
            return None;
        }
        // The load that was under way at standby starts paused.
        if std::mem::take(&mut self.held) {
            video.set_paused(true);
        }
        self.picture_since.get_or_insert(now);
        self.asked = None;
        self.position = video.position();
        let cx = self.context();
        let outro = self.playback.as_ref().and_then(|p| p.info().markers.outro);
        let credits = outro.map_or(cx.duration - CREDITS, |m| m.start_seconds);
        let near_end = self.next().is_some() && cx.duration > 0.0 && cx.position >= credits;
        if self.controls.countdown.tick(near_end, self.position.paused, elapsed)
            && let Some(next) = self.next()
        {
            return Some(Leave::Next(next));
        }
        if let Some(Action::Seek(to)) = self.controls.tick(now, self.position.paused) {
            self.seek(video, to);
        }
        None
    }

    fn seek(&mut self, video: &mut Video, to: f64) {
        video.seek(to);
        if let Some(playback) = self.playback.as_mut() {
            playback.seeked(to);
        }
        self.position.seconds = to;
        if self.playback.as_ref().and_then(|p| p.info().markers.intro).is_some_and(|m| to < m.start_seconds) {
            self.controls.rearm_skip();
        }
    }

    pub fn key(&mut self, key: Key, client: &Client, memory: &mut Memory, video: &mut Video) -> Option<Leave> {
        if self.trouble.is_some() {
            match key {
                Key::Left => self.trouble_focus = 0,
                Key::Right => self.trouble_focus = 1,
                Key::Back => return Some(Leave::Close),
                Key::Ok if self.trouble_focus == 1 => return Some(Leave::Close),
                Key::Ok => {
                    video.stop();
                    return Some(Leave::Next(self.target));
                }
                _ => {}
            }
            return None;
        }
        if !video.has_picture() {
            return (key == Key::Back).then_some(Leave::Close);
        }
        self.position = video.position();
        let cx = self.context();
        let rows = self.choices().len();
        match self.controls.key(key, Instant::now(), cx, rows)? {
            Action::Close => return Some(Leave::Close),
            Action::Toggle => {
                video.set_paused(!self.position.paused);
                self.position.paused = !self.position.paused;
            }
            Action::Seek(to) => self.seek(video, to),
            Action::SkipIntro => {
                if let Some(intro) = self.playback.as_ref()?.info().markers.intro {
                    self.seek(video, intro.end_seconds);
                }
            }
            Action::Stats => {
                self.stats = if self.stats.is_some() { None } else { Some(Instant::now() - STATS) };
            }
            Action::Next => return self.next().map(Leave::Next),
            Action::Open(menu) => {
                let current = self.choices().iter().position(|c| c.current).unwrap_or(0);
                self.controls.menu = Some((menu, current));
            }
            Action::Choose(menu, row) if self.is_delay(menu, row) => {
                self.shift_subtitles(video, -self.delay);
                self.controls.menu = Some((menu, row));
            }
            Action::Choose(menu, row) => self.choose(menu, row, client, memory, video),
            Action::Adjust(menu, row, way) if self.is_delay(menu, row) => self.shift_subtitles(video, way),
            Action::Adjust(..) => {}
        }
        None
    }

    /// The row under the subtitle tracks, there while the player draws one itself.
    fn delay_row(&self) -> Option<usize> {
        let info = self.playback.as_ref()?.info();
        let sub = info.subtitles.get(info.subtitle_index?)?;
        (!sub.needs_burn_in(info.direct_play)).then(|| info.subtitles.len() + 1)
    }

    fn is_delay(&self, menu: Menu, row: usize) -> bool {
        menu == Menu::Subtitles && self.delay_row() == Some(row)
    }

    /// `by` in tenths of a second.
    fn shift_subtitles(&mut self, video: &Video, by: i32) {
        self.delay = (self.delay + by).clamp(-600, 600);
        video.set_subtitle_delay(f64::from(self.delay) / 10.0);
    }

    /// A command of another app, once a picture shows; the error is what that app is told.
    pub fn command(
        &mut self,
        action: remote::Action,
        client: &Client,
        memory: &mut Memory,
        video: &mut Video,
    ) -> Result<Option<Leave>, &'static str> {
        let playback = self.playback.as_ref().filter(|_| video.has_picture() && self.trouble.is_none()).ok_or("no_player")?;
        let info = playback.info();
        let (menu, row) = match action {
            remote::Action::Next => return self.next().map(|n| Some(Leave::Next(n))).ok_or("no_next"),
            remote::Action::Seek(to) => {
                let end = self.context().duration;
                self.seek(video, if end > 0.0 { to.clamp(0.0, end) } else { to.max(0.0) });
                return Ok(None);
            }
            remote::Action::Play | remote::Action::Pause | remote::Action::Toggle => {
                let paused = match action {
                    remote::Action::Toggle => !video.position().paused,
                    action => action == remote::Action::Pause,
                };
                video.set_paused(paused);
                self.position.paused = paused;
                return Ok(None);
            }
            remote::Action::Audio(index) => (Menu::Audio, Some(index).filter(|&i| i < info.audio.len()).ok_or("no_track")?),
            remote::Action::Subtitle(None) => (Menu::Subtitles, 0),
            remote::Action::Subtitle(Some(key)) => {
                (Menu::Subtitles, 1 + info.subtitles.iter().position(|s| s.key() == key).ok_or("no_track")?)
            }
            remote::Action::Quality(None) => (Menu::Quality, 0),
            remote::Action::Quality(Some(id)) => (Menu::Quality, 1 + info.qualities.iter().position(|q| q.id == id).ok_or("no_quality")?),
            // The app's own: they need no picture.
            remote::Action::Load(_)
            | remote::Action::Browse { .. }
            | remote::Action::Stop
            | remote::Action::Volume(_)
            | remote::Action::Mute(_) => return Err("no_player"),
        };
        self.choose(menu, row, client, memory, video);
        Ok(None)
    }

    fn choose(&mut self, menu: Menu, row: usize, client: &Client, memory: &mut Memory, video: &mut Video) {
        let Some(playback) = self.playback.as_mut() else { return };
        let title = key(client, self.target.media);
        let stored = match menu {
            Menu::Audio => {
                let Some(track) = playback.info().audio.get(row) else { return };
                let value = remembered_audio(track);
                playback.select_audio(video, row);
                memory.change(&title, |p| p.audio = Some(value))
            }
            Menu::Subtitles => {
                let index = row.checked_sub(1);
                let value = remembered_subtitle(index.and_then(|i| playback.info().subtitles.get(i)));
                playback.select_subtitle(index);
                memory.change(&title, |p| p.subtitle = Some(value))
            }
            Menu::Quality => {
                let rung = row.checked_sub(1).and_then(|i| playback.info().qualities.get(i));
                let quality = rung.map(|q| q.id.clone());
                self.reopening = quality != self.quality;
                self.quality = quality;
                playback.select_quality(self.quality.clone());
                Ok(())
            }
        };
        if let Err(e) = stored {
            eprintln!("cannot remember the choice: {e}");
        }
    }
}

fn key(client: &Client, media: i64) -> String {
    format!("{}#{media}", client.server().unwrap_or_default())
}
