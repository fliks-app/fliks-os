//! The music that plays: a queue, one server session per track, the next one opened ahead so that nothing is cut.

use std::sync::Arc;
use std::thread::JoinHandle;

use super::queue::{Queue, Song};
use crate::api::Client;
use crate::playback::{Notice, Playback, PlaybackError, Player, Position, Request, Status, Track};
use crate::profile::DeviceCaps;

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
    pub at: f64,
    pub paused: bool,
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
    position: Position,
    status: Status,
    /// Sessions being released.
    leaving: Vec<JoinHandle<()>>,
}

impl Music {
    pub fn start(client: Arc<Client>, caps: DeviceCaps, queue: Queue, start: Start, status: Status) -> Self {
        let position = Position::default();
        let turn = client.turn();
        let mut music =
            Self { client, turn, caps, queue, current: None, next: None, refused: false, failed: 0, position, status, leaving: Vec::new() };
        music.open(None, start);
        music
    }

    pub fn replace(&mut self, player: &mut dyn Player, queue: Queue, start: Start, status: Status) {
        self.unchain(player);
        player.stop();
        (self.queue, self.status, self.failed) = (queue, status, 0);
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

    /// Asked to play and nothing heard yet.
    pub fn waiting(&self) -> bool {
        self.current.as_ref().is_some_and(|p| !p.ready())
    }

    fn session(&self, at: usize, before: Option<Playback>, start: Start) -> Playback {
        let song = self.queue.songs().nth(at).unwrap_or(self.queue.song());
        let track = Some(Track { item_id: song.item, level: song.level() });
        let turn = Some(self.turn);
        let (start_at, paused, status) = (Some(start.at), start.paused, self.status.clone());
        let request = Request { media_id: song.album, track, turn, start_at, paused, status, ..Request::default() };
        let (client, caps) = (self.client.clone(), self.caps.clone());
        match before {
            Some(old) => Playback::after(old, client, caps, request),
            None => Playback::start(client, caps, request),
        }
    }

    fn open(&mut self, before: Option<Playback>, start: Start) {
        let playback = self.session(self.queue.at(), before, start);
        playback.tell_queue(self.queue.told());
        self.current = Some(playback);
        self.stand(start);
    }

    fn stand(&mut self, Start { at, paused }: Start) {
        self.refused = false;
        self.position = Position { seconds: at, duration: self.song().seconds, paused };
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
        self.look_ahead(player);
        None
    }

    fn look_ahead(&mut self, player: &mut dyn Player) {
        let Position { seconds, duration, .. } = self.position;
        if self.next.is_none() && !self.refused && duration > 0.0 && duration - seconds <= AHEAD {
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
        self.queue.go(at);
        match (self.next.take(), self.current.take()) {
            (Some((_, next)), Some(old)) => {
                next.tell_queue(self.queue.told());
                next.follow(old);
                self.current = Some(next);
                self.stand(Start::default());
            }
            (_, old) => self.open(old, Start::default()),
        }
    }

    /// Nothing plays any more; the queue stays, on the start of its track.
    fn close(&mut self, player: &mut dyn Player) {
        self.unchain(player);
        player.stop();
        if let Some(old) = self.current.take() {
            self.part(old);
        }
        self.stand(Start { at: 0.0, paused: true });
        self.failed = 0;
    }

    pub fn go(&mut self, player: &mut dyn Player, to: usize) {
        self.failed = 0;
        self.unchain(player);
        player.stop();
        self.queue.go(to);
        let old = self.current.take();
        self.open(old, Start::default());
    }

    /// False when there is none.
    pub fn next(&mut self, player: &mut dyn Player) -> bool {
        let next = self.queue.next();
        next.into_iter().for_each(|at| self.go(player, at));
        next.is_some()
    }

    pub fn previous(&mut self, player: &mut dyn Player) {
        match self.queue.previous().filter(|_| self.position.seconds <= RESTART) {
            Some(at) => self.go(player, at),
            None => self.seek(player, 0.0),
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
