//! A live channel in the player: zapping, going back in what was received, tracks and recording.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fliks_core::api::{Client, Error, Result};
use fliks_core::focus::Key;
use fliks_core::livetv::{self, Channel, Filter, Guide, Listing, Program, Recordings, Refusal, Time, Tuner, Update};
use fliks_core::playback::{PlaybackError, Player, PlayerEvent};
use fliks_core::tracks::language;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::{Leave, Session, Trouble};
use crate::draw::{self, clock_at, now, sync};
use crate::pages::live::{episode, hours};
use crate::video::{Track, Video};
use crate::{AppWindow, LiveBarData, LiveControl, Message, PlayerChoice, PlayerData};

/// The bar leaves after this without a key.
const SHOWN: Duration = Duration::from_secs(5);
/// A stream that breaks is opened again this many times in a row.
const RETRIES: u8 = 3;
/// A picture that lasted this long makes the next break a new one.
const STEADY: Duration = Duration::from_secs(30);
/// A picture stuck this long is on a session the server no longer has.
const STUCK: Duration = Duration::from_secs(15);
const REREAD: Duration = Duration::from_secs(30);
const BACK: f64 = 10.0;
const FORWARD: f64 = 30.0;
/// Closer than this to the newest data is live.
const LIVE: f64 = 8.0;
/// Rows of a list in the panel.
const ROWS: usize = 8;

enum News {
    Lineup(Result<Vec<Channel>>),
    Guide(Time, usize, Result<Listing>),
    Recordings(Result<Recordings>),
    Recorded(std::result::Result<bool, Refusal>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Panel {
    Audio,
    Subtitles,
    Channels,
}

impl Panel {
    /// `PlayerData.menu`, which names the list.
    fn number(self) -> i32 {
        match self {
            Panel::Audio => 1,
            Panel::Subtitles => 2,
            Panel::Channels => 11,
        }
    }
}

pub struct Live {
    /// The channel asked for.
    channel: i64,
    filter: Filter,
    /// Whether the account may record.
    records: bool,
    client: Option<Arc<Client>>,
    tuner: Option<Tuner>,
    lineup: Vec<Channel>,
    guide: Guide,
    /// Guide pages that failed, asked for again at the next reread.
    failed: Vec<usize>,
    recordings: Recordings,
    read: Instant,
    sender: Sender<News>,
    news: Receiver<News>,
    retries: u8,
    opened: Option<Instant>,
    /// Since when the picture is paused, and stuck.
    paused: Option<Instant>,
    stalled: Option<Instant>,
    /// How far back the server keeps the channel.
    window: Duration,
    /// When the last pause began, and where live was then in the player's time.
    anchor: Option<(Instant, f64)>,
    /// Since the last key, while the bar shows.
    shown: Option<Instant>,
    focus: usize,
    /// The open list and its row.
    panel: Option<(Panel, usize)>,
    buttons: Rc<VecModel<LiveControl>>,
}

/// Where the bar's focus goes: what it offers changes under it.
fn offered(paused: bool, behind: f64, audio: usize, subtitles: usize, record: Option<bool>) -> Vec<LiveControl> {
    let mut buttons = vec![if paused { LiveControl::Play } else { LiveControl::Pause }];
    if behind > 0.0 {
        buttons.push(LiveControl::Live);
    }
    if audio > 1 {
        buttons.push(LiveControl::Audio);
    }
    if subtitles > 0 {
        buttons.push(LiveControl::Subtitles);
    }
    buttons.extend(record.map(|on| if on { LiveControl::Recording } else { LiveControl::Record }));
    buttons.push(LiveControl::Channels);
    buttons
}

/// Where live is in the player's time: a cache that filled during a pause stops short of it.
fn live_point(cached: f64, paused: Option<(Duration, f64)>) -> f64 {
    paused.map_or(cached, |(since, then)| cached.max(then + since.as_secs_f64()))
}

/// The next channel of the lineup, round and round.
fn zapped(at: usize, len: usize, up: bool) -> usize {
    (at + if up { 1 } else { len.saturating_sub(1) }) % len.max(1)
}

impl Live {
    pub fn new(channel_id: i64, filter: Filter, records: bool) -> Self {
        let (sender, news) = channel();
        Self {
            channel: channel_id,
            filter,
            records,
            client: None,
            tuner: None,
            lineup: Vec::new(),
            guide: Guide::default(),
            failed: Vec::new(),
            recordings: Recordings::default(),
            read: Instant::now(),
            sender,
            news,
            retries: 0,
            opened: None,
            paused: None,
            stalled: None,
            window: Duration::ZERO,
            anchor: None,
            shown: Some(Instant::now()),
            focus: 0,
            panel: None,
            buttons: Rc::default(),
        }
    }

    /// Opens the channel, once what played before has let go.
    pub fn start(&mut self, client: Arc<Client>, wake: fn()) {
        let tuner = Tuner::new(client.clone(), wake);
        tuner.tune(self.channel);
        self.tuner = Some(tuner);
        self.client = Some(client);
        let filter = self.filter.clone();
        self.ask(move |c| News::Lineup(livetv::channels(c, &filter)));
        self.read_recordings();
    }

    /// Releases the session; join it to know the server has heard.
    pub fn leave(self) -> Option<JoinHandle<()>> {
        self.tuner.map(Tuner::leave)
    }

    fn ask(&self, work: impl FnOnce(&Client) -> News + Send + 'static) {
        let Some(client) = self.client.clone() else { return };
        let sender = self.sender.clone();
        // The player may be gone by then.
        std::thread::spawn(move || sender.send(work(&client)).ok());
    }

    fn read_recordings(&mut self) {
        self.read = Instant::now();
        if self.records {
            self.ask(|c| News::Recordings(livetv::recordings(c)));
        }
    }

    fn at(&self) -> Option<usize> {
        self.lineup.iter().position(|c| c.id == self.channel)
    }

    fn info(&self) -> Option<&Channel> {
        self.lineup.get(self.at()?)
    }

    /// Keeps the programmes around now of the channel watched.
    fn read_guide(&mut self) {
        let present = now();
        if present < self.guide.from.0 || present + 3600 > self.guide.to.0 {
            self.guide = Guide::new(Time(present - 1800), Time(present + 6 * 3600), self.filter.clone());
        }
        let Some(at) = self.at() else { return };
        for page in self.guide.wanted(at..at + 1) {
            let (from, to, filter) = (self.guide.from, self.guide.to, self.filter.clone());
            self.ask(move |c| News::Guide(from, page, livetv::guide(c, from, to, &filter, page)));
        }
    }

    fn programs(&self) -> (Option<&Program>, Option<&Program>) {
        livetv::now_next(self.guide.programs(self.channel), Time(now()))
    }

    fn tune(&mut self, channel_id: i64, session: &mut Session, video: &mut Video) {
        (self.channel, self.retries, self.opened, self.focus) = (channel_id, 0, None, 0);
        session.trouble = None;
        video.halt();
        self.tuner.iter().for_each(|t| t.tune(channel_id));
        self.shown = Some(Instant::now());
    }

    fn zap(&mut self, up: bool, session: &mut Session, video: &mut Video) {
        if let Some(at) = self.at().filter(|_| self.lineup.len() > 1) {
            let next = self.lineup[zapped(at, self.lineup.len(), up)].id;
            self.tune(next, session, video);
        }
    }

    fn fail(session: &mut Session, video: &mut Video, why: PlaybackError) {
        video.halt();
        (session.trouble, session.trouble_focus) = (Some(Trouble::Failed(why)), 0);
    }

    /// The same channel again, a few times in a row at most.
    fn reopen(&mut self, session: &mut Session, video: &mut Video) {
        if self.retries < RETRIES {
            (self.retries, self.opened) = (self.retries + 1, None);
            video.halt();
            self.tuner.iter().for_each(|t| t.tune(self.channel));
        } else {
            Self::fail(session, video, PlaybackError::Lost);
        }
    }

    pub fn tick(&mut self, session: &mut Session, video: &mut Video) -> Option<Leave> {
        while let Some(update) = self.tuner.as_ref().and_then(Tuner::next) {
            match update {
                Update::Opened(tuned) if tuned.channel == self.channel => {
                    session.trouble = None;
                    (self.window, self.anchor) = (tuned.window, None);
                    video.time_shift(true);
                    video.load(&tuned.load);
                }
                // A channel zapped past.
                Update::Opened(_) => {}
                Update::Failed(PlaybackError::SignedOut) => return Some(Leave::SignIn),
                Update::Failed(why) => Self::fail(session, video, why),
            }
        }
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Lineup(Ok(lineup)) => self.lineup = lineup,
                News::Lineup(Err(Error::SignedOut)) => return Some(Leave::SignIn),
                News::Lineup(Err(e)) => eprintln!("live tv: channels not read: {e:?}"),
                News::Guide(from, _, Ok(page)) if from == self.guide.from => self.guide.take(page),
                News::Guide(from, page, Err(_)) if from == self.guide.from => self.failed.push(page),
                News::Guide(..) => {}
                News::Recordings(Ok(found)) => self.recordings = found,
                // The last read stays.
                News::Recordings(Err(_)) => {}
                News::Recorded(answer) => {
                    let message = match answer {
                        Ok(false) => Message::RecordingPlanned,
                        Ok(true) => Message::NoTuner,
                        Err(Refusal::NoLibrary) => Message::NoRecordingFolder,
                        Err(Refusal::NoAccess) => Message::RecordingDenied,
                        Err(Refusal::Other(_)) => Message::Failed,
                    };
                    self.read_recordings();
                    return Some(Leave::Toast(message));
                }
            }
        }
        while let Some(event) = video.poll() {
            match event {
                PlayerEvent::Ready => {
                    self.opened = Some(Instant::now());
                    session.picture_since.get_or_insert_with(Instant::now);
                }
                PlayerEvent::Unplayable => Self::fail(session, video, PlaybackError::Unplayable),
                // A live stream has no end: whatever closes it is a break.
                _ => self.reopen(session, video),
            }
        }
        let paused = video.position().paused;
        if paused && self.paused.is_none() {
            self.anchor = video.cached().map(|(_, end)| (Instant::now(), self.live_point(end)));
        }
        self.paused = paused.then(|| self.paused.unwrap_or_else(Instant::now));
        // No longer than the server keeps the past: a box left paused frees the provider's connection.
        let held = self.paused.is_some_and(|at| at.elapsed() < self.window);
        self.tuner.iter().for_each(|t| t.hold(held));
        self.stalled = (!paused && video.stalled()).then(|| self.stalled.unwrap_or_else(Instant::now));
        if self.stalled.is_some_and(|at| at.elapsed() >= STUCK) {
            self.stalled = None;
            self.reopen(session, video);
        }
        if self.opened.is_some_and(|at| at.elapsed() >= STEADY) {
            self.retries = 0;
        }
        if self.panel.is_none() && !video.position().paused && self.shown.is_some_and(|at| at.elapsed() >= SHOWN) {
            self.shown = None;
        }
        self.read_guide();
        if self.read.elapsed() >= REREAD {
            for page in self.failed.drain(..) {
                self.guide.forget(page);
            }
            self.read_recordings();
        }
        None
    }

    fn live_point(&self, cached: f64) -> f64 {
        live_point(cached, self.anchor.map(|(at, then)| (at.elapsed(), then)))
    }

    /// Seconds the picture is behind live; 0 when live.
    fn behind(&self, video: &Video) -> f64 {
        let behind = video.cached().map_or(0.0, |(_, end)| self.live_point(end) - video.position().seconds);
        if behind > LIVE { behind } else { 0.0 }
    }

    /// To the newest picture: the channel again when the cache stops short of it.
    fn go_live(&mut self, session: &mut Session, video: &mut Video) {
        video.set_paused(false);
        if video.cached().is_some_and(|(_, end)| self.live_point(end) - end > LIVE) {
            self.tune(self.channel, session, video);
        } else {
            Self::seek(video, f64::MAX);
        }
    }

    fn seek(video: &mut Video, by: f64) {
        if let Some((start, end)) = video.cached() {
            let to = video.position().seconds + by;
            video.seek_exact(to.clamp(start, (end - 2.0).max(start)));
        }
    }

    /// The recording of what is on, if the account may record it: true while there is one.
    fn recording(&self) -> Option<bool> {
        let (program, _) = self.programs();
        let program = program.filter(|_| self.records)?;
        Some(self.recordings.mine(self.channel, program.starts_at).is_some())
    }

    fn controls(&self, video: &Video) -> Vec<LiveControl> {
        let (audio, subtitles) = (video.tracks("audio").len(), video.tracks("sub").len());
        offered(video.position().paused, self.behind(video), audio, subtitles, self.recording())
    }

    fn open(&mut self, panel: Panel, video: &Video) {
        let row = match panel {
            Panel::Audio => video.tracks("audio").iter().position(|t| t.selected),
            Panel::Subtitles => video.tracks("sub").iter().position(|t| t.selected).map(|i| i + 1),
            Panel::Channels => self.at(),
        };
        self.panel = Some((panel, row.unwrap_or(0)));
    }

    fn len(&self, panel: Panel, video: &Video) -> usize {
        match panel {
            Panel::Audio => video.tracks("audio").len(),
            Panel::Subtitles => video.tracks("sub").len() + 1,
            Panel::Channels => self.lineup.len(),
        }
    }

    fn pick(&mut self, panel: Panel, row: usize, session: &mut Session, video: &mut Video) {
        let id = |tracks: Vec<Track>, row: Option<usize>| row.and_then(|i| tracks.get(i)).map(|t| t.id);
        match panel {
            Panel::Audio => {
                if let Some(track) = id(video.tracks("audio"), Some(row)) {
                    video.pick("aid", Some(track));
                }
            }
            Panel::Subtitles => video.pick("sid", id(video.tracks("sub"), row.checked_sub(1))),
            Panel::Channels => {
                if let Some(id) = self.lineup.get(row).map(|c| c.id).filter(|&id| id != self.channel) {
                    self.tune(id, session, video);
                }
            }
        }
        self.panel = None;
    }

    fn press(&mut self, session: &mut Session, video: &mut Video) {
        let Some(button) = self.controls(video).get(self.focus).copied() else { return };
        match button {
            LiveControl::Pause => video.set_paused(true),
            LiveControl::Play => video.set_paused(false),
            LiveControl::Live => self.go_live(session, video),
            LiveControl::Audio => self.open(Panel::Audio, video),
            LiveControl::Subtitles => self.open(Panel::Subtitles, video),
            LiveControl::Channels => self.open(Panel::Channels, video),
            LiveControl::Record => {
                if let Some(starts) = self.programs().0.map(|p| p.starts_at) {
                    let id = self.channel;
                    self.ask(move |c| News::Recorded(livetv::record(c, id, starts, false)));
                }
            }
            LiveControl::Recording => {}
        }
    }

    pub fn key(&mut self, key: Key, session: &mut Session, video: &mut Video) -> Option<Leave> {
        let was_shown = self.shown.is_some();
        if was_shown {
            self.shown = Some(Instant::now());
        }
        if let Some((panel, row)) = self.panel {
            match key {
                Key::Up => self.panel = Some((panel, row.saturating_sub(1))),
                Key::Down => self.panel = Some((panel, (row + 1).min(self.len(panel, video).saturating_sub(1)))),
                Key::Ok => self.pick(panel, row, session, video),
                Key::Back | Key::Left => self.panel = None,
                _ => {}
            }
            return None;
        }
        if session.trouble.is_some() {
            match key {
                Key::Left | Key::Right => session.trouble_focus = usize::from(key == Key::Right),
                Key::Ok if session.trouble_focus == 0 => self.tune(self.channel, session, video),
                Key::Ok | Key::Back => return Some(Leave::Close),
                Key::Up | Key::Down => self.zap(key == Key::Up, session, video),
                _ => {}
            }
            return None;
        }
        match key {
            Key::Up | Key::Down => self.zap(key == Key::Up, session, video),
            Key::PlayPause => video.set_paused(!video.position().paused),
            Key::Play => video.set_paused(false),
            Key::Pause => video.set_paused(true),
            Key::Rewind => Self::seek(video, -BACK),
            Key::Forward => Self::seek(video, FORWARD),
            Key::Menu => self.open(Panel::Channels, video),
            Key::Left if was_shown => self.focus = self.focus.saturating_sub(1),
            Key::Right if was_shown => self.focus = (self.focus + 1).min(self.controls(video).len() - 1),
            Key::Left => Self::seek(video, -BACK),
            Key::Right => Self::seek(video, FORWARD),
            Key::Ok if was_shown => self.press(session, video),
            Key::Ok => {}
            Key::Back if was_shown => {
                self.shown = None;
                return None;
            }
            Key::Back => return Some(Leave::Close),
            _ => return None,
        }
        self.shown = Some(Instant::now());
        None
    }

    fn choices(&self, panel: Panel, video: &Video) -> Vec<PlayerChoice> {
        let track = |t: Track| PlayerChoice {
            language: language(t.language.as_deref()).unwrap_or_default().into(),
            channels: t.channels as i32,
            title: t.title.into(),
            current: t.selected,
            ..PlayerChoice::default()
        };
        match panel {
            Panel::Audio => video.tracks("audio").into_iter().map(track).collect(),
            Panel::Subtitles => {
                let subtitles = video.tracks("sub");
                let off = PlayerChoice { off: true, current: subtitles.iter().all(|t| !t.selected), ..PlayerChoice::default() };
                // A subtitle's channel count means nothing.
                let rows = subtitles.into_iter().map(|t| PlayerChoice { channels: 0, ..track(t) });
                std::iter::once(off).chain(rows).collect()
            }
            Panel::Channels => self
                .lineup
                .iter()
                .map(|c| {
                    let number = c.number.map(|n| format!("{n}  ")).unwrap_or_default();
                    let label = format!("{number}{}", c.name).into();
                    PlayerChoice { label, current: c.id == self.channel, ..PlayerChoice::default() }
                })
                .collect(),
        }
    }

    pub fn render(&mut self, session: &mut Session, window: &AppWindow, video: &Video) {
        let data = window.global::<PlayerData>();
        super::view::hidden(window);
        data.set_live(true);
        data.set_stats(false);
        data.set_trouble(super::view::trouble(session.trouble.as_ref()));
        data.set_trouble_focus(session.trouble_focus as i32);
        if let Some(Trouble::Failed(PlaybackError::Capacity { limit, .. })) = session.trouble {
            data.set_limit(limit as i32);
            data.set_busy_device("".into());
        }
        let trouble = session.trouble.is_some();
        data.set_loading(!trouble && video.waiting());
        data.set_shown(!trouble && (self.shown.is_some() || !video.has_picture()));

        let bar = window.global::<LiveBarData>();
        let channel = self.info();
        bar.set_number(channel.and_then(|c| c.number).map(|n| n.to_string()).unwrap_or_default().into());
        bar.set_name(channel.map_or("", |c| c.name.as_str()).into());
        let (on, next) = self.programs();
        bar.set_title(on.map_or("", |p| p.title.as_str()).into());
        let episode = on.map(|p| episode(p.season_number, p.episode_number, p.subtitle.as_deref()));
        bar.set_episode(episode.unwrap_or_default().into());
        bar.set_text(on.and_then(|p| p.description.as_deref()).unwrap_or_default().into());
        bar.set_time(on.map(hours).unwrap_or_default().into());
        bar.set_next(next.map_or("", |p| p.title.as_str()).into());
        bar.set_next_time(next.map(|p| clock_at(p.starts_at.0)).unwrap_or_default().into());
        let behind = self.behind(video);
        let watched = now() - behind as i64;
        let progress = on.map(|p| (watched - p.starts_at.0) as f32 / (p.ends_at.0 - p.starts_at.0).max(1) as f32);
        bar.set_progress(progress.unwrap_or(-1.0));
        bar.set_behind(if behind > 0.0 { format!("−{}", draw::time(behind)).into() } else { "".into() });
        bar.set_recording(self.recording() == Some(true));
        let buttons = if self.shown.is_some() && video.has_picture() { self.controls(video) } else { Vec::new() };
        self.focus = self.focus.min(buttons.len().saturating_sub(1));
        sync(&self.buttons, buttons);
        bar.set_buttons(ModelRc::from(self.buttons.clone()));
        bar.set_focus(self.focus as i32);

        let Some((panel, row)) = self.panel else { return };
        let mut rows = self.choices(panel, video);
        let row = row.min(rows.len().saturating_sub(1));
        self.panel = Some((panel, row));
        // Only the rows on screen are made: a lineup has hundreds.
        let first = row.saturating_sub(ROWS / 2).min(rows.len().saturating_sub(ROWS));
        rows = rows.split_off(first);
        rows.truncate(ROWS);
        data.set_menu(panel.number());
        data.set_menu_list(panel.number());
        data.set_has_settings(false);
        data.set_has_parent(false);
        data.set_menu_pictures(false);
        data.set_menu_moves(false);
        data.set_menu_visible(ROWS as i32);
        data.set_menu_first(0);
        data.set_menu_row((row - first) as i32);
        sync(&session.rows, rows);
        data.set_rows(ModelRc::from(session.rows.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zapping_goes_round_the_lineup() {
        assert_eq!([zapped(0, 3, true), zapped(2, 3, true), zapped(0, 3, false)], [1, 0, 2]);
        assert_eq!(zapped(0, 1, false), 0);
    }

    #[test]
    fn a_pause_counts_past_the_end_of_a_full_cache() {
        let paused = Some((Duration::from_secs(180), 100.0));
        assert_eq!(live_point(130.0, None), 130.0);
        assert_eq!(live_point(130.0, paused), 280.0, "the cache stopped, live went on");
        assert_eq!(live_point(300.0, paused), 300.0, "the cache caught up");
    }

    #[test]
    fn the_bar_offers_only_what_the_channel_has() {
        use LiveControl::*;
        assert_eq!(offered(false, 0.0, 1, 0, None), [Pause, Channels]);
        assert_eq!(offered(true, 42.0, 2, 1, Some(false)), [Play, Live, Audio, Subtitles, Record, Channels]);
        assert_eq!(offered(false, 0.0, 1, 0, Some(true)), [Pause, Recording, Channels]);
    }
}
