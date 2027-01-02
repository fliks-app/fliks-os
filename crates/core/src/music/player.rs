//! The music that plays: a queue, one server session per track, the next one opened ahead so that nothing is cut.
//! An episode or an audiobook is a queue of one, where "next" and "previous" are its chapters.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::queue::{Queue, Song};
use crate::api::Client;
use crate::playback::{Chapter, Notice, Playback, PlaybackError, Player, Position, Request, Status, Track};
use crate::profile::DeviceCaps;
use crate::spoken::{self, Sleep};

/// Seconds before the end at which the next track is opened.
const AHEAD: f64 = 20.0;
/// Past this many seconds, "previous" starts the track again.
const RESTART: f64 = 3.0;
/// Songs in a row that cannot be read before the queue stops.
const GIVE_UP: u8 = 3;

#[derive(Debug, PartialEq)]
pub enum News {
    /// Another track plays, or the last one ended.
    Song,
    Failed(PlaybackError),
    /// Another device took the music over.
    Superseded,
}

/// Where a queue starts in its track.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Start {
    /// `None` is the start of a song, and where an episode or a book stopped.
    pub at: Option<f64>,
    pub paused: bool,
}

/// When the sleep timer pauses.
#[derive(Clone, Copy)]
enum Until {
    Time(Instant),
    /// A second of the book.
    Place(f64),
}

pub struct Music {
    client: Arc<Client>,
    /// The account that started it: no track is opened as another one.
    turn: u64,
    caps: DeviceCaps,
    queue: Queue,
    /// `None` once the music has ended or failed: playing starts the track again.
    current: Option<Playback>,
    /// The track that follows, opened ahead, by its place in the queue.
    next: Option<(usize, Playback)>,
    /// The next track could not be opened ahead: it is opened in its turn.
    refused: bool,
    failed: u8,
    /// Each song starts on its own, paused: the karaoke stage prepares it first.
    alone: bool,
    /// Semitones the current song is moved by.
    pitch: i32,
    /// Goes up each time the queue starts a song, the same one again included.
    starts: u32,
    position: Position,
    status: Status,
    rate: f64,
    sleep: Option<(Sleep, Until)>,
    /// Sessions being released.
    leaving: Vec<JoinHandle<()>>,
}

impl Music {
    pub fn start(client: Arc<Client>, caps: DeviceCaps, queue: Queue, start: Start, status: Status) -> Self {
        let position = Position::default();
        let turn = client.turn();
        let mut music = Self {
            client,
            turn,
            caps,
            queue,
            current: None,
            next: None,
            refused: false,
            failed: 0,
            alone: false,
            pitch: 0,
            starts: 0,
            position,
            status,
            rate: 1.0,
            sleep: None,
            leaving: Vec::new(),
        };
        music.open(None, start);
        music
    }

    pub fn replace(&mut self, player: &mut dyn Player, queue: Queue, start: Start, status: Status) {
        self.unchain(player);
        player.stop();
        (self.queue, self.status, self.failed, self.pitch) = (queue, status, 0, 0);
        (self.rate, self.sleep) = (1.0, None);
        let old = self.current.take();
        self.open(old, start);
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    pub fn song(&self) -> &Song {
        self.queue.song()
    }

    pub fn position(&self) -> Position {
        self.position
    }

    pub fn starts(&self) -> u32 {
        self.starts
    }

    pub fn pitch(&self) -> i32 {
        self.pitch
    }

    /// Asked to play and nothing heard yet.
    pub fn waiting(&self) -> bool {
        self.current.as_ref().is_some_and(|p| !p.ready())
    }

    /// Ended or failed: no session is open, and a seek would be lost.
    pub fn stopped(&self) -> bool {
        self.current.is_none()
    }

    fn session(&self, at: usize, before: Option<Playback>, start: Start) -> Playback {
        let song = self.queue.songs().nth(at).unwrap_or(self.queue.song());
        let pitch = if song.item == self.queue.song().item { self.pitch } else { 0 };
        let track = Some(Track { item_id: song.item, level: song.level(), pitch, spoken: song.spoken });
        let turn = Some(self.turn);
        let (start_at, paused, status) = (start.at.or((!song.spoken).then_some(0.0)), start.paused, self.status.clone());
        let request = Request { media_id: song.album, track, turn, start_at, paused, status, ..Request::default() };
        let (client, caps) = (self.client.clone(), self.caps.clone());
        match before {
            Some(old) => Playback::after(old, client, caps, request),
            None => Playback::start(client, caps, request),
        }
    }

    /// Without gapless: the next song opens in its turn, paused.
    pub fn set_alone(&mut self, player: &mut dyn Player, alone: bool) {
        if alone && !self.alone {
            self.unchain(player);
        }
        self.alone = alone;
    }

    /// Where the queue starts after leaving song `was`: the same one again keeps its key.
    fn fresh(&mut self, was: i64) -> Start {
        self.starts += 1;
        if self.song().item != was {
            self.pitch = 0;
        }
        Start { at: None, paused: self.alone }
    }

    /// Opens the song again at its place, in another key.
    pub fn set_pitch(&mut self, player: &mut dyn Player, pitch: i32) {
        let pitch = pitch.clamp(-12, 12);
        if pitch == self.pitch || self.current.is_none() {
            return;
        }
        self.pitch = pitch;
        let Position { seconds, paused, .. } = self.position;
        self.reopen(player, Start { at: Some(seconds), paused });
    }

    fn reopen(&mut self, player: &mut dyn Player, start: Start) {
        self.unchain(player);
        player.stop();
        let old = self.current.take();
        self.open(old, start);
    }

    /// See [`Queue::add`].
    pub fn add(&mut self, player: &mut dyn Player, song: Song, after: Option<i64>) {
        self.queue.add(song, after);
        self.edited(player);
    }

    fn open(&mut self, before: Option<Playback>, start: Start) {
        let playback = self.session(self.queue.at(), before, start);
        playback.tell_queue(self.queue.told());
        if self.rate != 1.0 {
            playback.set_rate(self.rate);
        }
        self.current = Some(playback);
        self.stand(start);
    }

    fn stand(&mut self, Start { at, paused }: Start) {
        self.refused = false;
        self.position = Position { seconds: at.unwrap_or(0.0), duration: self.song().seconds, paused };
    }

    fn part(&mut self, playback: Playback) {
        self.leaving.retain(|h| !h.is_finished());
        self.leaving.push(playback.leave());
    }

    /// Forgets what was opened ahead.
    fn unchain(&mut self, player: &mut dyn Player) {
        self.refused = false;
        if let Some((_, next)) = self.next.take() {
            player.line_up(None);
            self.part(next);
        }
    }

    /// Call on every turn of the UI loop.
    pub fn tick(&mut self, player: &mut dyn Player) -> Option<News> {
        let playback = self.current.as_mut()?;
        let mut loaded = false;
        for notice in playback.sync(player) {
            match notice {
                Notice::Loading => loaded = true,
                // Paused by the session until the server answers.
                Notice::Reconnecting => {}
                Notice::Ended => {
                    self.advance(player);
                    return Some(News::Song);
                }
                Notice::Failed(e) => {
                    // The other key could not be had: the song goes on as it was.
                    if self.pitch != 0 && e != PlaybackError::SignedOut {
                        self.set_pitch(player, 0);
                        return Some(News::Failed(e));
                    }
                    let unread = matches!(e, PlaybackError::FileMissing | PlaybackError::Unplayable | PlaybackError::Truncated);
                    let failed = self.failed + 1;
                    match self.queue.next().filter(|_| unread && failed < GIVE_UP) {
                        Some(at) => {
                            self.go(player, at);
                            self.failed = failed;
                        }
                        None => self.close(player),
                    }
                    return Some(News::Failed(e));
                }
                Notice::Superseded => return Some(News::Superseded),
            }
        }
        let ready = playback.ready();
        if loaded {
            // A session opened again: the player lost what was chained to the old file.
            self.unchain(player);
        }
        if !ready {
            return None;
        }
        let now = player.position();
        let duration = if now.duration > 0.0 { now.duration } else { self.position.duration };
        self.position = Position { duration, ..now };
        self.doze(player);
        self.look_ahead(player);
        None
    }

    fn look_ahead(&mut self, player: &mut dyn Player) {
        let Position { seconds, duration, .. } = self.position;
        if self.next.is_none() && !self.refused && !self.alone && duration > 0.0 && duration - seconds <= AHEAD {
            self.next = self.queue.follows().map(|at| (at, self.session(at, None, Start::default())));
        }
        // An account at its limit of streams cannot open two: the gap is then heard.
        if let Some((_, next)) = self.next.as_mut()
            && next.line_up(player).is_err()
        {
            self.unchain(player);
            self.refused = true;
        }
    }

    /// A track played to its end.
    fn advance(&mut self, player: &mut dyn Player) {
        self.failed = 0;
        let Some(at) = self.queue.follows() else { return self.close(player) };
        let was = self.song().item;
        self.queue.go(at);
        let start = self.fresh(was);
        match (self.next.take(), self.current.take()) {
            (Some((_, next)), Some(old)) => {
                next.tell_queue(self.queue.told());
                next.follow(old);
                self.current = Some(next);
                self.stand(Start::default());
            }
            (_, old) => self.open(old, start),
        }
    }

    /// Nothing plays any more; the queue stays, on the start of its track.
    fn close(&mut self, player: &mut dyn Player) {
        self.unchain(player);
        player.stop();
        if let Some(old) = self.current.take() {
            self.part(old);
        }
        self.sleep = None;
        self.stand(Start { at: Some(0.0), paused: true });
        (self.failed, self.pitch) = (0, 0);
    }

    pub fn go(&mut self, player: &mut dyn Player, to: usize) {
        self.failed = 0;
        let was = self.song().item;
        self.queue.go(to);
        let start = self.fresh(was);
        self.reopen(player, start);
    }

    /// False when there is none.
    pub fn next(&mut self, player: &mut dyn Player) -> bool {
        if self.song().spoken {
            // Where it resumes is not known while it opens.
            match spoken::next_chapter(self.chapters(), self.position.seconds) {
                _ if self.waiting() => {}
                Some(at) => self.seek(player, at),
                None if self.chapters().is_empty() => self.jump(player, spoken::FORWARD),
                None => {}
            }
            return true;
        }
        let next = self.queue.next();
        next.into_iter().for_each(|at| self.go(player, at));
        next.is_some()
    }

    pub fn previous(&mut self, player: &mut dyn Player) {
        if self.song().spoken {
            // Without chapters it steps back: it never takes a book to its start.
            return match self.chapters() {
                [] => self.jump(player, -spoken::BACK),
                _ if self.waiting() => {}
                chapters => self.seek(player, spoken::previous_chapter(chapters, self.position.seconds)),
            };
        }
        match self.queue.previous().filter(|_| self.position.seconds <= RESTART) {
            Some(at) => self.go(player, at),
            None => self.seek(player, 0.0),
        }
    }

    /// From where it is; nothing while the place to resume is not known.
    pub fn jump(&mut self, player: &mut dyn Player, by: f64) {
        if !self.waiting() {
            self.seek(player, self.position.seconds + by);
        }
    }

    /// Of the book that plays, once its session is open.
    pub fn chapters(&self) -> &[Chapter] {
        self.current.as_ref().map_or(&[], |p| &p.info().chapters)
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// The player's speed is the caller's to set.
    pub fn set_rate(&mut self, rate: f64) {
        self.rate = rate;
        self.current.iter().for_each(|p| p.set_rate(rate));
    }

    pub fn sleep(&self) -> Option<Sleep> {
        self.sleep.map(|(choice, _)| choice)
    }

    pub fn cycle_sleep(&mut self) {
        let end = || spoken::next_chapter(self.chapters(), self.position.seconds).unwrap_or(self.position.duration);
        self.sleep = Sleep::after(self.sleep()).map(|choice| match choice {
            Sleep::Minutes(m) => (choice, Until::Time(Instant::now() + Duration::from_secs(60 * u64::from(m)))),
            Sleep::Chapter => (choice, Until::Place(end())),
        });
    }

    fn doze(&mut self, player: &mut dyn Player) {
        let due = self.sleep.is_some_and(|(_, until)| match until {
            Until::Time(at) => Instant::now() >= at,
            Until::Place(at) => self.position.seconds >= at - 0.3,
        });
        if due {
            self.sleep = None;
            self.set_paused(player, true);
        }
    }

    pub fn toggle(&mut self, player: &mut dyn Player) {
        self.set_paused(player, !self.position.paused);
    }

    pub fn set_paused(&mut self, player: &mut dyn Player, paused: bool) {
        let Some(playback) = self.current.as_mut() else {
            if !paused {
                self.open(None, Start::default());
            }
            return;
        };
        playback.set_paused(player, paused);
        self.position.paused = paused;
    }

    pub fn seek(&mut self, player: &mut dyn Player, to: f64) {
        let Some(playback) = self.current.as_mut() else { return };
        self.position.seconds = to.clamp(0.0, self.position.duration);
        if playback.ready() {
            player.seek(self.position.seconds);
        }
        playback.seeked(self.position.seconds);
    }

    pub fn report(&mut self, status: Status) {
        for playback in self.current.iter().chain(self.next.as_ref().map(|(_, p)| p)) {
            playback.report(status.clone());
        }
        self.status = status;
    }

    /// See [`Playback::taken_over`].
    pub fn taken_over(&self, sid: &str) {
        self.current.iter().for_each(|p| p.taken_over(sid.into()));
    }

    pub fn shuffle(&mut self, player: &mut dyn Player) {
        self.queue.shuffle(!self.queue.shuffled());
        self.edited(player);
    }

    pub fn cycle_repeat(&mut self, player: &mut dyn Player) {
        self.queue.cycle_repeat();
        self.edited(player);
    }

    fn edited(&mut self, player: &mut dyn Player) {
        self.unchain(player);
        self.current.iter().for_each(|p| p.tell_queue(self.queue.told()));
    }

    /// Ends the music and waits for the server to hear of it; the player is the caller's to stop.
    pub fn shutdown(mut self) {
        for playback in self.next.take().map(|(_, p)| p).into_iter().chain(self.current.take()) {
            playback.shutdown();
        }
        self.leaving.drain(..).for_each(|h| drop(h.join()));
    }
}

#[cfg(test)]
mod tests;
