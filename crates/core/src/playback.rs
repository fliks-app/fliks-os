//! One playback: open, heartbeat, recovery, release. A worker thread owns the server session;
//! the UI thread talks to it through [`Playback`], which never blocks.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::api::{Client, Error, encode};
use crate::karaoke;
use crate::models::{List, Season};
use crate::profile::{DeviceCaps, device_profile};
use crate::remote;
use crate::spoken;
use crate::tracks::{self, AudioTrack, Prefs, Subtitle, SubtitleRow, SubtitleStream};

const BEAT: Duration = Duration::from_secs(10);
const ATTEMPTS: u32 = 3;
const BACKOFF: Duration = Duration::from_secs(2);
/// A server out of reach is tried again for this long, every 10 s at most.
const OUTAGE: Duration = Duration::from_secs(600);
/// After a longer one the film comes back paused: nobody may be watching any more.
const AWAY: Duration = Duration::from_secs(60);
/// How often, and how many times, a last position the server missed is sent again.
const LATE: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(30) };
const LATE_TRIES: u32 = 120;
/// Without the player's own duration, an end this far before the server's is a broken stream.
const CUT_SHORT: f64 = 30.0;
/// Seconds played past a load's start that earn fresh recovery attempts.
const HEALTHY: f64 = 5.0;
/// What the resume place may add to the start, the other reads done.
const GRACE: Duration = Duration::from_millis(250);
/// A resumed film starts this far before the kept place.
const RECAP: f64 = 10.0;
/// A position this far from where playing would have led is a seek.
const SEEK: f64 = 3.0;
/// How often a steady position is handed to the worker.
const REPORT: Duration = Duration::from_millis(250);

// ---- what the player and the UI see ----

/// No `Debug`: the URL carries a token.
#[derive(Clone)]
pub struct Load {
    pub url: String,
    /// Sent as `Host` when `url` holds an address in place of the server's name.
    pub host: Option<String>,
    pub start: f64,
    pub paused: bool,
    /// mpv's `alang`.
    pub audio_language: Option<String>,
    /// Music: no picture, and this many decibels added.
    pub music: Option<f64>,
    /// The file as it is: what it names is not followed.
    pub direct: bool,
    /// The black bars the picture holds, to cut when it fills the screen.
    pub crop: Option<Crop>,
}

/// In pixels of the source.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Crop {
    pub width: u32,
    pub height: u32,
    pub x: u32,
    pub y: u32,
}

/// No `Debug`: the URL carries a token.
#[derive(Clone, PartialEq)]
pub enum SubtitleSource {
    /// ffmpeg stream index inside the file being played.
    Embedded(u32),
    Url(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Position {
    pub seconds: f64,
    /// 0 while unknown.
    pub duration: f64,
    pub paused: bool,
}

/// Whether `next`, taken `elapsed` after `last`, is not where playing would have led.
fn jumped(last: Position, next: Position, elapsed: Duration) -> bool {
    let played = if last.paused { 0.0 } else { elapsed.as_secs_f64() };
    (next.seconds - last.seconds - played).abs() > SEEK
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayerEvent {
    /// The file of the last `load` is open: tracks can be chosen, the position is real.
    Ready,
    Ended,
    Failed,
    /// The file is open and this device cannot show it.
    Unplayable,
    /// A film's file closed short of its end, or before the position asked for was shown.
    Unreached {
        /// Whether the file was read to its last byte; `None` when its size is not known.
        read: Option<bool>,
        /// The time of the last data.
        data_to: Option<f64>,
    },
}

/// What a player does for the session and the controls. Every call returns at once.
pub trait Player {
    /// Opens a file with no subtitle showing. No event of the previous file may be reported afterwards.
    fn load(&mut self, load: &Load);
    /// Chains a file to the one playing, whose `Ended` then comes just before the `Ready` of this one. `None` unchains it.
    fn line_up(&mut self, load: Option<&Load>);
    fn set_paused(&mut self, paused: bool);
    fn seek(&mut self, seconds: f64);
    /// Never short of the place: a marker or a chapter.
    fn seek_exact(&mut self, seconds: f64) {
        self.seek(seconds);
    }
    fn stop(&mut self);
    /// Position in the source's audio list, which the server's HLS renditions keep.
    fn set_audio(&mut self, index: usize);
    /// `plain`: text with no style of its own, so the viewer's height applies to it.
    fn set_subtitle(&mut self, source: Option<&SubtitleSource>, plain: bool);
    fn position(&self) -> Position;
    /// The position is one asked for, not yet shown.
    fn seeking(&self) -> bool {
        false
    }
    fn poll(&mut self) -> Option<PlayerEvent>;
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    pub start_seconds: f64,
    pub end_seconds: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub struct Markers {
    pub intro: Option<Marker>,
    /// The credits.
    pub outro: Option<Marker>,
}

/// `by` seconds before `at`, but never back into an intro or credits already over.
pub fn stepped_back(at: f64, by: f64, markers: Markers) -> f64 {
    let over = [markers.intro, markers.outro].into_iter().flatten().map(|m| m.end_seconds).filter(|&end| end <= at);
    over.fold((at - by).max(0.0), f64::max)
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Quality {
    pub id: String,
    pub label: String,
    pub height: u32,
    pub total_bitrate_bps: u32,
    pub low_bandwidth: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NextEpisode {
    pub episode_id: i64,
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
    pub still_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub start_seconds: f64,
    pub title: Option<String>,
}

/// Another file of the same film or episode.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub file_id: i64,
    pub label: String,
}

/// The session as it stands, for the controls.
#[derive(Debug, Clone, Default)]
pub struct Info {
    pub file_id: i64,
    pub duration: f64,
    pub direct_play: bool,
    pub markers: Markers,
    /// In order; empty on a server that has none.
    pub chapters: Vec<Chapter>,
    pub versions: Vec<Version>,
    pub next: Option<NextEpisode>,
    pub audio: Vec<AudioTrack>,
    pub audio_index: Option<usize>,
    pub subtitles: Vec<Subtitle>,
    pub subtitle_index: Option<usize>,
    pub qualities: Vec<Quality>,
    /// The rung the server settled on.
    pub quality: Option<String>,
    /// The quality asked for could not be served: the file plays as it is.
    pub quality_refused: bool,
    pub delivery: Delivery,
    /// The place a resume stepped back from, until the viewer moves.
    pub kept: Option<f64>,
}

impl Info {
    /// Text the player draws in its own style.
    pub fn plain_subtitle(&self) -> bool {
        let sub = self.subtitle_index.and_then(|i| self.subtitles.get(i));
        sub.is_some_and(|s| !s.image && !s.styled && !matches!(s.codec.as_str(), "ass" | "ssa"))
    }
}

/// What the server does with the file, for the statistics.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Delivery {
    pub play_method: String,
    /// The video is the file's own, bars included.
    pub video_copy_stream: bool,
    pub hw_accel: Option<String>,
    pub output_video_codec: Option<String>,
    pub output_audio_codec: Option<String>,
    pub transcode_reasons: Vec<Reason>,
    pub source: Source,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Reason {
    pub flag: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Source {
    pub container: Option<String>,
    pub format_bit_rate: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub video_codec: Option<String>,
    pub video_profile: Option<String>,
    pub video_bit_depth: Option<u32>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<u32>,
    pub audio_sample_rate: Option<u32>,
    pub crop: Option<Crop>,
}

/// Another session holding one of the account's slots: `DELETE /api/stream/sessions/{sid}` frees it.
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Busy {
    pub sid: String,
    pub device: String,
    pub title: Option<String>,
}

/// Its number, device and title stay out of the log.
impl std::fmt::Debug for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Busy")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlaybackError {
    Offline,
    SignedOut,
    /// The file is gone, or not visible to this account.
    FileMissing,
    /// The file holds nothing this route can play.
    Unplayable,
    /// The account's limit of streams, or of transcodes, is reached.
    Capacity {
        transcode: bool,
        limit: u32,
        sessions: Vec<Busy>,
    },
    /// The server cannot, or was told not to, convert this video.
    ConversionOff,
    /// No playback node can run it.
    NoNode,
    /// The streaming engine is down or not ready.
    Unavailable,
    /// The session or the player kept failing.
    Lost,
    /// The file's data stops before its length says.
    Truncated,
    Server(u16),
}

impl PlaybackError {
    /// The server is away or starting: worth waiting for.
    fn outage(&self) -> bool {
        match self {
            Self::Offline | Self::Unavailable => true,
            // A 500 on a stream is as often that file's: it gets the few tries of any failure.
            Self::Server(status) => *status != 500 && Error::Status(*status).passes(),
            _ => false,
        }
    }

    fn may_pass(&self) -> bool {
        matches!(self, Self::Offline | Self::Unavailable | Self::Server(_))
    }
}

impl From<Error> for PlaybackError {
    fn from(e: Error) -> Self {
        match e {
            Error::Offline(_) | Error::NotTheServer => Self::Offline,
            Error::SignedOut => Self::SignedOut,
            Error::Status(s) => Self::Server(s),
            Error::Decode(_) => Self::Server(200),
        }
    }
}

pub enum Notice {
    /// The server is out of reach: the player is paused until it answers.
    Reconnecting,
    /// A load was handed to the player; [`Playback::info`] is fresh.
    Loading,
    /// Played to the end; [`Info::next`] says what follows.
    Ended,
    /// Terminal. The session is released.
    Failed(PlaybackError),
    /// Another device took the playback over.
    Superseded,
}

/// A track of the album `media_id`.
#[derive(Clone, Copy)]
pub struct Track {
    pub item_id: i64,
    /// Decibels to add.
    pub level: f64,
    /// Semitones: the server converts a track that is moved.
    pub pitch: i32,
    /// An episode or a book.
    pub spoken: bool,
}

#[derive(Clone, Default)]
pub struct Request {
    /// Called when an answer is ready for [`Playback::sync`].
    pub wake: Option<fn()>,
    pub media_id: i64,
    pub track: Option<Track>,
    /// The account it plays for, by its number; `None` for the one in use.
    pub turn: Option<u64>,
    pub episode_id: Option<i64>,
    /// `None` resumes where the server says, `Some(0.0)` starts over.
    pub start_at: Option<f64>,
    pub quality: Option<String>,
    pub prefs: Prefs,
    /// What [`tracks::remembered_audio`] and [`tracks::remembered_subtitle`] stored for this media.
    pub saved_audio: Option<String>,
    pub saved_subtitle: Option<String>,
    /// What another app asked for with the title; the file only when it still exists.
    pub file_id: Option<i64>,
    pub paused: bool,
    pub audio: Option<usize>,
    /// A [`Subtitle::key`]; `Some(None)` for no subtitle.
    pub subtitle: Option<Option<String>>,
    pub status: Status,
    /// [`Info::kept`] of the session this one takes over.
    pub kept: Option<f64>,
    /// The file the caller expects to play: its token is asked beside the title.
    pub likely_file: Option<i64>,
    /// Whether a playlist goes on after this; `None` leaves it to the show's episodes.
    pub queued: Option<bool>,
}

/// What the heartbeat tells the apps that drive this device, besides the playback.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Percent.
    pub volume: u8,
    pub muted: bool,
    /// The TV holds the level: another app is offered none.
    pub volume_fixed: bool,
    /// The last remote command and what became of it.
    pub answer: Option<remote::Answer>,
    /// Told with a track only.
    pub karaoke: karaoke::Report,
}

// ---- the handle ----

/// What the player says names the load it is about, so a replaced one is ignored.
enum Command {
    Position {
        load: u64,
        position: Position,
        at: Instant,
    },
    Ended {
        load: u64,
    },
    PlayerFailed {
        load: u64,
    },
    Unplayable {
        load: u64,
    },
    Unreached {
        load: u64,
        read: Option<bool>,
        data_to: Option<f64>,
    },
    /// The place and the pause asked for, which the picture may not show yet.
    Seek(f64),
    Forget,
    Pause(bool),
    Audio(usize),
    Subtitle(Option<usize>),
    Quality(Option<String>),
    Caps {
        caps: DeviceCaps,
        /// Where the player is, once it plays this load.
        position: Option<Position>,
    },
    Status(Status),
    Queued(Option<bool>),
    Rate(f64),
    TakenOver(String),
    Queue(Value),
    /// The worker of the track before: this session speaks once that one is over.
    After(JoinHandle<()>),
}

struct Opened {
    number: u64,
    info: Info,
    load: Load,
    subtitle: Option<SubtitleSource>,
}

enum Update {
    /// The session of the current load is going away.
    Reopening,
    Open(Box<Opened>),
    Reconnecting,
    /// The heartbeats stopped, or started again, being answered.
    Unanswered(bool),
    Subtitle(Option<SubtitleSource>, Option<usize>),
    /// What ran out was the end of the film.
    Ended,
    Failed(PlaybackError),
    Superseded,
}

/// Dropping it ends the session: the worker sends the last position and releases it.
pub struct Playback {
    commands: Sender<Command>,
    updates: Receiver<Update>,
    worker: JoinHandle<()>,
    info: Info,
    subtitle: Option<SubtitleSource>,
    ready: bool,
    /// Asked for while nothing was open.
    paused: Option<bool>,
    number: u64,
    /// Between a release and the next load: the player still plays the old one.
    stale: bool,
    unanswered: bool,
    sent: Option<(Position, Instant)>,
    seek_to: Option<f64>,
}

impl Playback {
    pub fn start(client: Arc<Client>, caps: DeviceCaps, request: Request) -> Self {
        Self::spawn(client, caps, request, None)
    }

    /// Opens its session once `old` has released its own.
    pub fn after(old: Self, client: Arc<Client>, caps: DeviceCaps, request: Request) -> Self {
        Self::spawn(client, caps, request, Some(old.leave()))
    }

    fn spawn(client: Arc<Client>, caps: DeviceCaps, request: Request, old: Option<JoinHandle<()>>) -> Self {
        let (commands, inbox) = channel();
        let (out, updates) = channel();
        // Made here: it plays for the account in use now.
        let machine = Machine::new(client, caps, request, out);
        let worker = std::thread::spawn(move || {
            if let Some(old) = old {
                let _ = old.join();
            }
            work(machine, inbox);
        });
        Self {
            commands,
            updates,
            worker,
            info: Info::default(),
            subtitle: None,
            ready: false,
            paused: None,
            number: 0,
            stale: false,
            unanswered: false,
            sent: None,
            seek_to: None,
        }
    }

    /// The server misses the heartbeats: what the player still has plays on, then it waits for it.
    pub fn unanswered(&self) -> bool {
        self.unanswered
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Ends the session and waits for the server to hear of it: for when the app exits.
    pub fn shutdown(self) {
        let _ = self.leave().join();
    }

    /// Ends the session without waiting.
    pub fn leave(self) -> JoinHandle<()> {
        self.worker
    }

    /// The file of the current load is open.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// Also holds for the file on its way.
    pub fn set_paused(&mut self, player: &mut dyn Player, paused: bool) {
        self.paused = (!self.ready).then_some(paused);
        player.set_paused(paused);
        self.send(Command::Pause(paused));
    }

    /// Chains what this session opened to what plays, for a session that waits its turn.
    pub fn line_up(&mut self, player: &mut dyn Player) -> Result<(), PlaybackError> {
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Open(opened) => {
                    self.number = opened.number;
                    self.info = opened.info;
                    player.line_up(Some(&opened.load));
                }
                Update::Failed(e) => return Err(e),
                Update::Reopening
                | Update::Reconnecting
                | Update::Unanswered(_)
                | Update::Subtitle(..)
                | Update::Ended
                | Update::Superseded => {}
            }
        }
        Ok(())
    }

    /// Its turn has come: it reports once `old` is over.
    pub fn follow(&self, old: Self) {
        self.send(Command::After(old.leave()));
    }

    /// What the heartbeat says of the queue.
    pub fn tell_queue(&self, queue: Value) {
        self.send(Command::Queue(queue));
    }

    fn send(&self, command: Command) {
        // A finished worker has nothing left to be told.
        let _ = self.commands.send(command);
    }

    /// Call on every turn of the UI loop: moves loads and events between the player and the session.
    pub fn sync(&mut self, player: &mut dyn Player) -> Vec<Notice> {
        let mut notices = Vec::new();
        // Read before any new load is applied: these are about the file playing now.
        let mut events = Vec::new();
        while let Some(event) = player.poll() {
            events.push(event);
            // What comes next is about the file chained to this one.
            if event == PlayerEvent::Ended {
                break;
            }
        }
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Reopening => {
                    self.ready = false;
                    self.stale = true;
                }
                Update::Open(mut opened) => {
                    opened.load.paused = self.paused.unwrap_or(opened.load.paused);
                    self.ready = false;
                    self.stale = false;
                    self.unanswered = false;
                    self.number = opened.number;
                    self.sent = None;
                    events.clear();
                    // The worker may not know yet of a track picked while it reopened.
                    let audio_index = self.info.audio_index.or(opened.info.audio_index);
                    self.info = Info { audio_index, ..opened.info };
                    self.subtitle = opened.subtitle;
                    player.load(&opened.load);
                    notices.push(Notice::Loading);
                }
                Update::Reconnecting => {
                    player.set_paused(true);
                    notices.push(Notice::Reconnecting);
                }
                Update::Unanswered(unanswered) => self.unanswered = unanswered,
                Update::Subtitle(source, index) => {
                    self.info.subtitle_index = index;
                    self.subtitle = source;
                    if self.ready {
                        player.set_subtitle(self.subtitle.as_ref(), self.info.plain_subtitle());
                    }
                }
                Update::Ended => notices.push(Notice::Ended),
                Update::Failed(e) => {
                    self.ready = false;
                    player.stop();
                    notices.push(Notice::Failed(e));
                }
                Update::Superseded => {
                    self.ready = false;
                    player.stop();
                    notices.push(Notice::Superseded);
                }
            }
        }
        if self.stale {
            events.clear();
        }
        let load = self.number;
        for event in events {
            match event {
                PlayerEvent::Ready => {
                    self.ready = true;
                    if let Some(paused) = self.paused.take() {
                        player.set_paused(paused);
                    }
                    if let Some(to) = self.seek_to.take() {
                        player.seek(to);
                    }
                    if let Some(index) = self.info.audio_index {
                        player.set_audio(index);
                    }
                    player.set_subtitle(self.subtitle.as_ref(), self.info.plain_subtitle());
                }
                PlayerEvent::Ended if self.cut_short() => {
                    self.ready = false;
                    self.send(Command::PlayerFailed { load });
                }
                PlayerEvent::Ended => {
                    self.ready = false;
                    self.send(Command::Ended { load });
                    notices.push(Notice::Ended);
                }
                PlayerEvent::Unplayable => {
                    self.ready = false;
                    self.send(Command::Unplayable { load });
                }
                PlayerEvent::Failed => {
                    self.ready = false;
                    self.send(Command::PlayerFailed { load });
                }
                PlayerEvent::Unreached { read, data_to } => {
                    self.ready = false;
                    self.send(Command::Unreached { load, read, data_to });
                }
            }
        }
        // A position only asked for must not become the resume point.
        if self.ready && !player.seeking() {
            let (position, at) = (player.position(), Instant::now());
            let due = self
                .sent
                .is_none_or(|(last, then)| at - then >= REPORT || position.paused != last.paused || jumped(last, position, at - then));
            if due {
                self.sent = Some((position, at));
                self.send(Command::Position { load, position, at });
            }
        }
        notices
    }

    fn cut_short(&self) -> bool {
        self.sent.is_some_and(|(last, _)| last.duration <= 0.0 && self.info.duration - last.seconds > CUT_SHORT)
    }

    /// A seek made while nothing is open, or the session reopens: the next load would undo it.
    pub fn seeked(&mut self, seconds: f64) {
        self.send(Command::Seek(seconds));
        if !self.ready {
            self.seek_to = Some(seconds);
        }
    }

    /// The viewer moved: the place a resume stepped back from no longer counts.
    pub fn forget_kept(&mut self) {
        self.info.kept = None;
        self.send(Command::Forget);
    }

    pub fn select_audio(&mut self, player: &mut dyn Player, index: usize) {
        if index >= self.info.audio.len() {
            return;
        }
        self.info.audio_index = Some(index);
        if self.ready {
            player.set_audio(index);
        }
        self.send(Command::Audio(index));
    }

    /// A track the player cannot draw reopens the session with it burned in.
    pub fn select_subtitle(&mut self, index: Option<usize>) {
        self.send(Command::Subtitle(index));
    }

    /// `None` lets the server decide.
    pub fn select_quality(&mut self, quality: Option<String>) {
        self.send(Command::Quality(quality));
    }

    /// The device can take something else: the session is opened again, as the viewer had it.
    pub fn set_caps(&self, player: &dyn Player, caps: DeviceCaps) {
        let position = self.ready.then(|| player.position());
        self.send(Command::Caps { caps, position });
    }

    /// Told to the server at once.
    /// The playback speed, for the apps that follow this device.
    pub fn set_rate(&self, rate: f64) {
        self.send(Command::Rate(rate));
    }

    pub fn report(&self, status: Status) {
        self.send(Command::Status(status));
    }

    /// [`Request::queued`] again: the queue changed under this session.
    pub fn set_queued(&self, queued: Option<bool>) {
        self.send(Command::Queued(queued));
    }

    /// Another device took the server session `sid`: nothing happens when it is not this one.
    pub fn taken_over(&self, sid: String) {
        self.send(Command::TakenOver(sid));
    }
}

fn work(mut machine: Machine, inbox: Receiver<Command>) {
    machine.start();
    while !machine.done {
        let wait = machine.deadline().map_or(BEAT, |at| at.saturating_duration_since(Instant::now()));
        match inbox.recv_timeout(wait) {
            Ok(command) => {
                machine.handle(command, Instant::now());
                // What queued up during a request is read before the clock is looked at.
                while let Ok(command) = inbox.try_recv() {
                    machine.handle(command, Instant::now());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        machine.tick(Instant::now());
    }
    machine.finish();
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

// ---- server answers ----

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StreamInfo {
    audio: Vec<AudioTrack>,
    subtitles: Vec<SubtitleStream>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    id: i64,
    episode_id: Option<i64>,
    quality: Option<String>,
    stream_info: Option<StreamInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Title {
    #[serde(default)]
    title: String,
    original_language: Option<String>,
    files: List<File>,
    seasons: Option<List<Season>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    session_id: String,
    play_method: String,
    play_url: String,
    media_file_id: Option<i64>,
    start_at_seconds: Option<f64>,
    duration_seconds: Option<f64>,
    markers: Option<Markers>,
    chapters: Option<List<Chapter>>,
    quality: Option<String>,
    qualities: Option<List<Quality>>,
    burn_in_dropped: Option<i64>,
    #[serde(flatten)]
    rest: serde_json::Map<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Refusal {
    code: Option<String>,
    limit: u32,
    sessions: Vec<Busy>,
}

fn refusal(status: u16, body: &[u8]) -> PlaybackError {
    let r: Refusal = serde_json::from_slice(body).unwrap_or_default();
    match (status, r.code.as_deref()) {
        (404, _) => PlaybackError::FileMissing,
        (422, _) => PlaybackError::Unplayable,
        (409, Some(code @ ("stream_user_at_capacity" | "transcode_user_at_capacity"))) => {
            let transcode = code.starts_with("transcode");
            PlaybackError::Capacity { transcode, limit: r.limit, sessions: r.sessions }
        }
        (409, Some("video_conversion_off")) => PlaybackError::ConversionOff,
        (503, Some("playback_node_unavailable")) => PlaybackError::NoNode,
        (503, _) => PlaybackError::Unavailable,
        _ => PlaybackError::Server(status),
    }
}

/// The token that reads `file`, as an address holds it.
pub(crate) fn stream_token(client: &Client, turn: u64, file: i64) -> Result<String, PlaybackError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Token {
        stream_token: String,
    }
    let body = json!({"mediaFileId": file});
    let token: Token = request(client, turn, "POST", "/api/auth/stream-token", Some(&body))?;
    Ok(encode(&token.stream_token))
}

fn request<T: DeserializeOwned>(client: &Client, turn: u64, method: &str, path: &str, body: Option<&Value>) -> Result<T, PlaybackError> {
    let (status, bytes) = client.exchange(turn, method, path, body)?;
    if !(200..300).contains(&status) {
        return Err(refusal(status, &bytes));
    }
    serde_json::from_slice(&bytes).map_err(|_| PlaybackError::Server(status))
}

fn next_episode(title: &Title, current: i64) -> Option<NextEpisode> {
    let mut seasons: Vec<&Season> = title.seasons.as_ref()?.0.iter().filter(|s| s.season_number > 0).collect();
    seasons.sort_by_key(|s| s.season_number);
    let playable = seasons.into_iter().flat_map(|s| {
        let mut episodes: Vec<_> = s.episodes.iter().collect();
        episodes.sort_by_key(|e| e.episode_number);
        episodes.into_iter().map(|e| (s.season_number, e))
    });
    let mut playable = playable.filter(|(_, e)| title.files.0.iter().any(|f| f.episode_id == Some(e.id)));
    playable.find(|(_, e)| e.id == current)?;
    playable.next().map(|(season_number, e)| NextEpisode {
        episode_id: e.id,
        season_number,
        episode_number: e.episode_number,
        title: e.title.clone(),
        still_url: e.still_url.clone(),
    })
}

/// The show's name and what follows `left` in it; `None` when `playing` is already past `left`.
pub fn resume_after(
    client: &Client,
    media: i64,
    left: i64,
    playing: Option<i64>,
) -> crate::api::Result<Option<(String, Option<NextEpisode>)>> {
    let title: Title = client.get(&format!("/api/media/{media}"))?;
    let next = next_episode(&title, left);
    let mut later = std::iter::successors(next.clone(), |n| next_episode(&title, n.episode_id));
    Ok((!later.any(|n| Some(n.episode_id) == playing)).then_some((title.title, next)))
}

// ---- the session, driven by a clock it is given ----

struct Machine {
    client: Arc<Client>,
    /// The account it plays for: nothing is sent as another one.
    turn: u64,
    caps: DeviceCaps,
    request: Request,
    out: Sender<Update>,
    /// The number of the last load asked for.
    load: u64,
    file_id: i64,
    token: String,
    /// The file `token` was just asked for, ahead of its use.
    authorized: Option<i64>,
    sid: Option<String>,
    info: Info,
    queue: Value,
    queue_told: bool,
    /// The row the live session burns into the picture.
    burned: Option<i64>,
    /// A picture has shown at the asked quality, so its conversion works.
    shown: bool,
    /// The last place shown; `target` and `wanted_paused` are what was asked since.
    position: Position,
    target: Option<f64>,
    wanted_paused: Option<bool>,
    /// This film already closed short with its size known and not read to.
    ran_out: bool,
    /// The place of before a resume's step back, saved again if left before reaching it.
    kept: Option<f64>,
    /// The last position report of the live load; none until the player is ready.
    seen: Option<Instant>,
    beaten: Option<Instant>,
    /// Something the apps that drive this device wait for.
    due: bool,
    /// The last heartbeat found no server.
    unanswered: bool,
    /// The server took a heartbeat of this load.
    answered: bool,
    attempts: u32,
    rate: f64,
    loaded_at: f64,
    retry_at: Option<Instant>,
    /// Since when the server has been out of reach, and how long the next wait is.
    down: Option<Instant>,
    waits: u32,
    done: bool,
}

impl Machine {
    fn new(client: Arc<Client>, caps: DeviceCaps, request: Request, out: Sender<Update>) -> Self {
        let position = Position { paused: request.paused, ..Position::default() };
        let kept = request.kept;
        Self {
            turn: request.turn.unwrap_or_else(|| client.turn()),
            client,
            caps,
            request,
            out,
            load: 0,
            file_id: 0,
            token: String::new(),
            authorized: None,
            sid: None,
            info: Info::default(),
            queue: Value::Null,
            queue_told: true,
            burned: None,
            shown: false,
            position,
            target: None,
            wanted_paused: None,
            ran_out: false,
            kept,
            seen: None,
            beaten: None,
            due: false,
            answered: false,
            unanswered: false,
            attempts: 0,
            down: None,
            waits: 0,
            rate: 1.0,
            loaded_at: 0.0,
            retry_at: None,
            done: false,
        }
    }

    fn start(&mut self) {
        if let Err(e) = self.prepare().and_then(|()| self.open(self.request.start_at)) {
            self.fail(e);
        }
    }

    /// The file and its tracks: read once, kept across reopenings.
    fn prepare(&mut self) -> Result<(), PlaybackError> {
        if self.request.track.is_some() {
            return Ok(());
        }
        let media = self.request.media_id;
        // Also from the beginning: the version last watched stays.
        let resume = (self.request.start_at.is_none() || self.request.file_id.is_none()).then(|| self.ask_resume_place());
        let (client, turn) = (self.client.clone(), self.turn);
        let likely = self.request.file_id.or(self.request.likely_file);
        let (title, rows, token) = std::thread::scope(|s| {
            let path = format!("/api/media/{media}/subtitles");
            let client = &client;
            let rows = s.spawn(move || request::<List<SubtitleRow>>(client, turn, "GET", &path, None));
            let token = likely.map(|file| s.spawn(move || stream_token(client, turn, file)));
            let title = request::<Title>(client, turn, "GET", &format!("/api/media/{media}"), None);
            (title, rows.join(), token.and_then(|t| t.join().ok()))
        });
        let title = title?;
        let (place, watched) = resume.and_then(|r| r.recv_timeout(GRACE).ok()).unwrap_or_default();
        self.kept = place.filter(|_| self.request.start_at.is_none()).or(self.kept);
        let mut files = title.files.0.iter().filter(|f| f.episode_id == self.request.episode_id);
        // A title reopens on the version last watched, unless another was asked for.
        let named = files.clone().find(|f| Some(f.id) == self.request.file_id.or(watched));
        let file = named.or_else(|| files.next()).ok_or(PlaybackError::FileMissing)?;
        self.file_id = file.id;
        // A wrong guess or a refusal: the token is asked again in its turn, and says why.
        if likely == Some(file.id)
            && let Some(Ok(token)) = token
        {
            (self.token, self.authorized) = (token, likely);
        }
        // A title still plays when its subtitle list cannot be read.
        let rows = rows.ok().and_then(|r| r.ok()).map(|l| l.0).unwrap_or_default();
        let no_streams = StreamInfo::default();
        let streams = file.stream_info.as_ref().unwrap_or(&no_streams);
        let prefs = &self.request.prefs;
        let info = &mut self.info;
        info.file_id = file.id;
        let others = title.files.0.iter().filter(|f| f.episode_id == self.request.episode_id);
        info.versions.clear();
        for f in others {
            let name = f.quality.clone().filter(|q| !q.is_empty()).unwrap_or_else(|| format!("#{}", f.id));
            // Two files of one quality still need telling apart.
            let same = info.versions.iter().filter(|v| v.label == name || v.label.starts_with(&format!("{name} ("))).count();
            let label = if same == 0 { name } else { format!("{name} ({})", same + 1) };
            info.versions.push(Version { file_id: f.id, label });
        }
        info.audio = streams.audio.clone();
        let (original, saved) = (title.original_language.as_deref(), self.request.saved_audio.as_deref());
        info.audio_index = tracks::pick_audio(&info.audio, &prefs.audio, prefs.audio_description, original, saved);
        info.audio_index = self.request.audio.filter(|&i| i < info.audio.len()).or(info.audio_index);
        info.subtitles = tracks::subtitles(&rows, file.id, &streams.subtitles);
        info.next = self.request.episode_id.and_then(|e| next_episode(&title, e));
        self.choose_subtitle(true);
        Ok(())
    }

    /// Where the server would resume and in which file, on a thread of its own: a late answer leaves it to say so.
    fn ask_resume_place(&self) -> Receiver<(Option<f64>, Option<i64>)> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct State {
            position_seconds: f64,
            completed: bool,
            media_file_id: Option<i64>,
        }
        let episode = self.request.episode_id.map_or_else(String::new, |e| format!("?episodeId={e}"));
        let path = format!("{}{episode}", self.state_path());
        let (client, turn) = (self.client.clone(), self.turn);
        let (out, answer) = channel();
        std::thread::spawn(move || {
            let state = request::<State>(&client, turn, "GET", &path, None).ok().filter(|s| !s.completed);
            // The server's own rule for a place worth resuming.
            let place = state.as_ref().filter(|s| s.position_seconds > 10.0).map(|s| s.position_seconds);
            let _ = out.send((place, state.and_then(|s| s.media_file_id)));
        });
        answer
    }

    /// The one asked for by hand, else the default for how the file is delivered.
    fn pick(&self, direct: bool) -> Option<usize> {
        let info = &self.info;
        let spoken = info.audio_index.and_then(|i| info.audio.get(i)?.language.as_deref());
        let saved = self.request.saved_subtitle.as_deref();
        match &self.request.subtitle {
            Some(asked) => asked.as_ref().and_then(|key| info.subtitles.iter().position(|s| s.key() == *key)),
            None => tracks::pick_subtitle(&info.subtitles, &self.request.prefs, spoken, saved, direct),
        }
    }

    fn choose_subtitle(&mut self, direct: bool) {
        self.info.subtitle_index = self.pick(direct);
    }

    /// Gives up the quality asked for; true when there was one.
    fn drop_quality(&mut self) -> bool {
        let had = self.request.quality.take().is_some();
        self.info.quality_refused |= had;
        had
    }

    fn subtitle(&self) -> Option<&Subtitle> {
        self.info.subtitle_index.and_then(|i| self.info.subtitles.get(i))
    }

    fn authorize(&mut self) -> Result<(), PlaybackError> {
        self.token = stream_token(&self.client, self.turn, self.file_id)?;
        Ok(())
    }

    /// A track has its own route, and its file is known from the answer only.
    fn open_track(&mut self, track: Track, start_at: Option<f64>) -> Result<Answer, PlaybackError> {
        // Without a start the server resumes where the account stopped.
        let start = start_at.map_or_else(String::new, |at| format!("?startAt={}", at as u64));
        // A key is only asked of a song, which always has a start.
        let key = if track.pitch != 0 { format!("&pitchSemitones={}", track.pitch) } else { String::new() };
        let path = format!("/api/items/{}/playback-info{start}{key}", track.item_id);
        let mut profile = device_profile(self.client.identity(), &self.caps);
        let mut answer: Answer = request(&self.client, self.turn, "POST", &path, Some(&profile))?;
        let parts = answer.rest.get("parts").and_then(Value::as_array).map(|p| spoken::part_chapters(p)).unwrap_or_default();
        if parts.len() > 1 && answer.play_method == "DirectPlay" {
            // The player has one timeline: the server joins the files of a book in one stream.
            self.sid = Some(answer.session_id.clone());
            self.release();
            profile["supportsDirectPlay"] = false.into();
            answer = request(&self.client, self.turn, "POST", &path, Some(&profile))?;
            if answer.chapters.as_ref().is_none_or(|c| c.0.is_empty()) {
                answer.chapters = Some(List(parts));
            }
        }
        self.sid = Some(answer.session_id.clone());
        self.file_id = answer.media_file_id.ok_or(PlaybackError::FileMissing)?;
        self.info.file_id = self.file_id;
        self.authorize()?;
        Ok(answer)
    }

    fn open_title(&mut self, start_at: Option<f64>) -> Result<Answer, PlaybackError> {
        // Reopenings ask a fresh one.
        if self.authorized.take() != Some(self.file_id) {
            self.authorize()?;
        }
        let mut burn = self.subtitle().filter(|s| s.needs_burn_in(true)).map(|s| s.id);
        let answer = loop {
            let mut path = format!("/api/stream/{}/playback-info?token={}", self.file_id, self.token);
            if let Some(start) = start_at {
                path += &format!("&startAt={}", start as u64);
            }
            if let Some(index) = self.info.audio_index {
                path += &format!("&audioStreamIndex={index}");
            }
            if let Some(quality) = &self.request.quality {
                path += &format!("&startQuality={}", encode(quality));
            }
            if let Some(id) = burn {
                path += &format!("&burnInSubtitleId={id}");
            }
            let answer: Answer =
                match request(&self.client, self.turn, "POST", &path, Some(&device_profile(self.client.identity(), &self.caps))) {
                    // It cannot convert to that quality now: the file may still play as it is.
                    Err(e) if !e.outage() && self.drop_quality() => continue,
                    answer => answer?,
                };
            self.sid = Some(answer.session_id.clone());
            let direct = answer.play_method == "DirectPlay";
            self.choose_subtitle(direct);
            match self.subtitle().filter(|s| s.needs_burn_in(direct)) {
                // Only the answer tells whether the player gets the file itself.
                Some(sub) if burn.is_none() && answer.burn_in_dropped.is_none() => {
                    burn = Some(sub.id);
                    self.release();
                }
                _ => break answer,
            }
        };
        if answer.burn_in_dropped.is_some() {
            burn = None;
            // A bitmap has no other way to the screen; styled text is still drawn as a file.
            if self.subtitle().is_some_and(|s| s.image) {
                self.info.subtitle_index = None;
            }
        }
        self.burned = burn;
        Ok(answer)
    }

    /// Opens a server session and hands the player its URL.
    fn open(&mut self, start_at: Option<f64>) -> Result<(), PlaybackError> {
        // A resume opens the session where it will play, or the conversion starts twice.
        let asked = start_at.or_else(|| self.kept.map(|at| stepped_back(at, RECAP, Markers::default())));
        let answer = match self.request.track {
            Some(track) => self.open_track(track, start_at)?,
            None => self.open_title(asked)?,
        };
        self.queue_told = self.queue.is_null();

        self.info.markers = answer.markers.unwrap_or_default();
        let start = match (start_at, self.kept) {
            (None, Some(kept)) => stepped_back(kept, RECAP, self.info.markers),
            _ => start_at.or(answer.start_at_seconds).unwrap_or(0.0),
        };
        self.info.kept = self.kept;
        self.info.direct_play = answer.play_method == "DirectPlay";
        self.info.duration = answer.duration_seconds.unwrap_or(0.0);
        self.info.chapters = answer.chapters.map(|c| c.0).unwrap_or_default();
        self.info.quality = answer.quality;
        // Only for display: a field this app does not understand must not stop the film.
        let delivery = serde_json::from_value(Value::Object(answer.rest)).unwrap_or_default();
        self.info.delivery = Delivery { play_method: answer.play_method, ..delivery };
        self.info.qualities = answer.qualities.map(|q| q.0).unwrap_or_default();
        let shown = if self.target.is_some() { self.position.seconds } else { start };
        self.position = Position { seconds: shown, duration: self.info.duration, paused: self.position.paused };
        self.seen = None;
        self.loaded_at = start;

        let load = Load {
            url: self.play_url(&answer.play_url, asked.unwrap_or(start))?,
            host: self.client.player_host(),
            start,
            paused: self.wanted_paused.unwrap_or(self.position.paused),
            audio_language: self.info.audio_index.and_then(|i| tracks::language(self.info.audio[i].language.as_deref())),
            music: self.request.track.map(|t| t.level),
            direct: self.info.direct_play,
            // A converted picture comes already cut.
            crop: self.info.delivery.source.crop.filter(|_| self.info.delivery.video_copy_stream),
        };
        let subtitle = self.subtitle_source()?;
        eprintln!("player: answer");
        (self.down, self.waits) = (None, 0);
        self.update(Update::Open(Box::new(Opened { number: self.load, info: self.info.clone(), load, subtitle })));
        Ok(())
    }

    fn server(&self) -> Result<String, PlaybackError> {
        self.client.player_server().ok_or(PlaybackError::SignedOut)
    }

    /// Built here with a fresh token, like every Fliks client; `playUrl` gives the path and `remux`.
    fn play_url(&self, play_url: &str, start: f64) -> Result<String, PlaybackError> {
        let (path, query) = play_url.split_once('?').unwrap_or((play_url, ""));
        let sid = encode(self.sid.as_deref().unwrap_or_default());
        let mut url = format!("{}{path}?token={}&sid={sid}", self.server()?, self.token);
        if !self.info.direct_play && self.request.track.is_none() {
            if query.split('&').any(|p| p == "remux=1") {
                url += "&remux=1";
            } else if let Some(quality) = &self.request.quality {
                url += &format!("&startQuality={}", encode(quality));
            }
            if start >= 1.0 {
                url += &format!("&startAt={}", start as u64);
            }
            url += "&device=desktop";
        }
        Ok(url)
    }

    fn subtitle_source(&self) -> Result<Option<SubtitleSource>, PlaybackError> {
        let Some(sub) = self.subtitle().filter(|s| self.burned != Some(s.id)) else { return Ok(None) };
        let path = match sub.stream_index {
            Some(index) if self.info.direct_play => return Ok(Some(SubtitleSource::Embedded(index))),
            // A bitmap inside a file the player does not get cannot be shown without a burn-in.
            Some(_) if sub.image => return Ok(None),
            Some(index) => format!("embedded/{index}"),
            None => sub.id.to_string(),
        };
        let sid = encode(self.sid.as_deref().unwrap_or_default());
        let (server, file, token) = (self.server()?, self.file_id, &self.token);
        Ok(Some(SubtitleSource::Url(format!("{server}/api/stream/{file}/subtitles/{path}/download?token={token}&sid={sid}"))))
    }

    fn update(&self, update: Update) {
        // Nobody listens once the handle is dropped.
        let _ = self.out.send(update);
        if let Some(wake) = self.request.wake {
            wake();
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.retry_at.or_else(|| self.seen.and(self.beaten).map(|at| at + BEAT))
    }

    fn handle(&mut self, command: Command, now: Instant) {
        if self.done {
            return;
        }
        match command {
            Command::Position { load, position, at } if load == self.load => self.report(position, at, now),
            Command::Ended { load } if load == self.load => self.ended(now),
            Command::PlayerFailed { load } if load == self.load => self.recover(now),
            Command::Unplayable { load } if load == self.load => self.fail(PlaybackError::Unplayable),
            Command::Unreached { load, read, data_to } if load == self.load => self.unreached(read, data_to, now),
            Command::Position { .. }
            | Command::Ended { .. }
            | Command::PlayerFailed { .. }
            | Command::Unplayable { .. }
            | Command::Unreached { .. } => {}
            Command::Seek(to) => self.target = Some(to),
            Command::Forget => self.kept = None,
            Command::Pause(paused) => self.wanted_paused = Some(paused),
            Command::Audio(index) => {
                let old = self.pick(self.info.direct_play);
                self.info.audio_index = Some(index);
                self.due = true;
                // The language habits follow the sound; a subtitle picked by hand stays.
                let new = self.pick(self.info.direct_play);
                if new != old && new != self.info.subtitle_index && self.sid.is_some() {
                    self.info.subtitle_index = new;
                    self.show_subtitle(now);
                }
            }
            Command::Rate(rate) => {
                self.due |= rate != self.rate;
                self.rate = rate;
            }
            Command::Status(status) => {
                self.request.status = status;
                self.due = true;
            }
            Command::Queued(queued) => {
                self.due |= queued != self.request.queued;
                self.request.queued = queued;
            }
            Command::TakenOver(sid) if self.sid.as_ref() == Some(&sid) => self.superseded(),
            Command::TakenOver(_) => {}
            Command::Queue(queue) => {
                (self.queue, self.queue_told) = (queue, false);
                if self.seen.is_some() {
                    self.beat(now);
                }
            }
            Command::After(old) => drop(old.join()),
            Command::Subtitle(index) => {
                let index = index.filter(|&i| i < self.info.subtitles.len());
                self.info.subtitle_index = index;
                self.request.subtitle = Some(self.subtitle().map(Subtitle::key));
                self.due = true;
                self.show_subtitle(now);
            }
            Command::Caps { caps, position } => {
                let other = caps.hdr10 != self.caps.hdr10;
                self.caps = caps;
                if other {
                    self.position = position.unwrap_or(self.position);
                    self.reopen(now);
                }
            }
            Command::Quality(quality) => {
                if quality != self.request.quality {
                    (self.request.quality, self.info.quality_refused, self.shown) = (quality, false, false);
                    self.reopen(now);
                }
            }
        }
    }

    /// Has the player show the chosen subtitle: a burn-in needs a new session.
    fn show_subtitle(&mut self, now: Instant) {
        let direct = self.info.direct_play;
        let burn = self.subtitle().filter(|s| s.needs_burn_in(direct)).map(|s| s.id);
        if burn != self.burned {
            return self.reopen(now);
        }
        match self.subtitle_source() {
            Ok(source) => self.update(Update::Subtitle(source, self.info.subtitle_index)),
            Err(e) => self.fail(e),
        }
    }

    /// `at` is when the position was taken, which a slow request leaves well behind `now`.
    fn report(&mut self, next: Position, at: Instant, now: Instant) {
        let duration = if next.duration > 0.0 { next.duration } else { self.info.duration };
        let changed = match self.seen {
            None => true,
            Some(last) => next.paused != self.position.paused || jumped(self.position, next, at - last),
        };
        self.shown = true;
        self.kept = self.kept.filter(|&kept| next.seconds < kept);
        if next.seconds - self.loaded_at >= HEALTHY {
            (self.attempts, self.ran_out) = (0, false);
        }
        self.position = Position { duration, ..next };
        (self.target, self.wanted_paused) = (None, None);
        self.seen = Some(at);
        if changed {
            self.beat(now);
        }
    }

    fn tick(&mut self, now: Instant) {
        if self.done {
        } else if self.retry_at.is_some_and(|at| now >= at) {
            self.retry_at = None;
            self.again(now);
        } else if self.seen.is_some() && (self.due || self.beaten.is_none_or(|at| now - at >= BEAT)) {
            self.beat(now);
        }
    }

    /// Sends the heartbeat; the answer may say the session is gone or taken over.
    fn beat(&mut self, now: Instant) {
        let Some(sid) = self.sid.clone() else { return };
        self.beaten = Some(now);
        self.due = false;
        let answer = self.send_beat(Some(&sid));
        let unanswered = answer.as_ref().is_err_and(PlaybackError::outage);
        if unanswered != self.unanswered {
            self.unanswered = unanswered;
            self.update(Update::Unanswered(unanswered));
        }
        match answer {
            Ok(answer) if answer["superseded"] == true => self.superseded(),
            Ok(answer) if answer["sessionLost"] == true => {
                // A load the server has heard of owes nothing to the losses before it.
                if std::mem::take(&mut self.answered) {
                    self.attempts = 0;
                }
                self.recover(now);
            }
            Ok(_) => (self.queue_told, self.answered) = (true, true),
            Err(PlaybackError::SignedOut) => self.fail(PlaybackError::SignedOut),
            // A missed beat costs nothing: the next one carries the newer position.
            _ => {}
        }
    }

    fn superseded(&mut self) {
        self.release();
        // Another device owns the position now.
        self.beaten = None;
        self.done = true;
        self.update(Update::Superseded);
    }

    fn beat_body(&self, sid: Option<&str>) -> Value {
        let Status { volume, muted, volume_fixed, answer, karaoke } = &self.request.status;
        let rung = |q: &Quality| json!({"id": q.id, "label": q.label, "lowBandwidth": q.low_bandwidth == Some(true)});
        let automatic = json!({"id": "auto", "label": "Auto"});
        let qualities: Vec<Value> = std::iter::once(automatic).chain(self.info.qualities.iter().map(rung)).collect();
        let after = self.queue["itemIds"].as_array().map_or(0, Vec::len) as u64;
        let queued = self.queue["repeat"] == "all" || self.queue["index"].as_u64().is_some_and(|i| i + 1 < after);
        let mut body = json!({
            "positionSeconds": self.position.seconds,
            "durationSeconds": self.position.duration,
            "mediaFileId": self.file_id,
            "episodeId": self.request.episode_id,
            "sessionId": sid,
            "state": if self.position.paused { "paused" } else { "playing" },
            "quality": self.info.quality,
            "audioTrackIndex": self.info.audio_index,
            "subtitleId": self.subtitle().map(Subtitle::key),
            "qualities": qualities,
            "hasNext": self.request.queued.unwrap_or(self.info.next.is_some() || queued),
            "playbackRate": self.rate,
            "supportsVolume": !volume_fixed,
            "volume": f64::from(*volume) / 100.0,
            "muted": muted,
            "lastCmdId": answer.as_ref().map(|a| &a.id.id),
            "lastCmdRefused": answer.as_ref().and_then(|a| a.refused),
        });
        if let Some(track) = self.request.track {
            body["itemId"] = track.item_id.into();
        }
        // An episode or a book is never sung.
        if self.request.track.is_some_and(|t| !t.spoken) {
            // `karaokeStage` has the server prepare the next songs, and the other apps offer the stage.
            body["karaokeStage"] = karaoke.stage.into();
            body["karaokeHold"] = karaoke.hold.into();
            body["stemsAvailable"] = karaoke.stems.into();
            body["stemMode"] = if karaoke.stems { karaoke.mix.mode.name() } else { "original" }.into();
            body["vocalLevel"] = f64::from(if karaoke.stems { karaoke.mix.voice() } else { 1.0 }).into();
            body["pitch"] = karaoke.pitch.into();
            body["canShiftKey"] = true.into();
        }
        if !self.queue_told {
            body["queue"] = self.queue.clone();
        }
        body
    }

    fn state_path(&self) -> String {
        format!("/api/playback/media/{}/state", self.request.media_id)
    }

    fn send_beat(&self, sid: Option<&str>) -> Result<Value, PlaybackError> {
        self.put_state(&self.beat_body(sid))
    }

    fn send_closing(&self, dated: bool) -> Result<Value, PlaybackError> {
        let mut body = self.beat_body(self.sid.as_deref());
        if dated {
            body["playedAt"] = json!(now_ms());
        }
        self.put_state(&body)
    }

    fn put_state(&self, body: &Value) -> Result<Value, PlaybackError> {
        let (status, bytes) = self.client.exchange(self.turn, "PUT", &self.state_path(), Some(body))?;
        if status >= 300 {
            return Err(refusal(status, &bytes));
        }
        Ok(serde_json::from_slice(&bytes).unwrap_or_default())
    }

    fn release(&mut self) {
        if let Some(sid) = self.sid.take() {
            // Unreachable server: its own timeout reaps the session.
            let _ = self.client.exchange(self.turn, "DELETE", &format!("/api/stream/sessions/{}", encode(&sid)), None);
        }
    }

    /// Ends the current load: what the player still says about it no longer counts.
    fn drop_load(&mut self) {
        self.load += 1;
        (self.unanswered, self.answered) = (false, false);
        self.seen = None;
        self.update(Update::Reopening);
        self.release();
    }

    /// A new session at the current position, asked for by the viewer.
    fn reopen(&mut self, now: Instant) {
        self.attempts = 0;
        self.retry_at = None;
        self.drop_load();
        if let Err(e) = self.open(Some(self.aim())) {
            self.retry(e, now);
        }
    }

    fn recover(&mut self, now: Instant) {
        // A conversion that never showed a picture gives way to the file on its second failure.
        if !self.shown && self.attempts > 0 && self.drop_quality() {
            self.attempts = 0;
        } else if self.attempts >= ATTEMPTS {
            return self.fail(PlaybackError::Lost);
        }
        self.attempts += 1;
        self.again(now);
    }

    /// Where a new session goes: the place asked for, else the last one shown.
    fn aim(&self) -> f64 {
        self.target.unwrap_or(self.position.seconds)
    }

    fn ended(&mut self, now: Instant) {
        let end = self.position.duration.max(self.position.seconds);
        self.position = Position { seconds: end, paused: true, ..self.position };
        self.beat(now);
        self.seen = None;
    }

    /// The file closed short: what was read says whether the film is over, cut, or its stream failed.
    fn unreached(&mut self, read: Option<bool>, data_to: Option<f64>, now: Instant) {
        let length = self.info.duration;
        if length > 0.0 && data_to.is_some_and(|to| length - to <= CUT_SHORT) {
            self.ended(now);
            return self.update(Update::Ended);
        }
        // Read to its last byte, or twice not even that far: the file's. A converted film has no size.
        let cut = self.info.direct_play
            && match read {
                Some(true) => true,
                Some(false) => std::mem::replace(&mut self.ran_out, true),
                None => false,
            };
        if cut {
            return self.fail(PlaybackError::Truncated);
        }
        self.target = Some(self.aim());
        self.recover(now);
    }

    /// A new session for the same playback.
    fn again(&mut self, now: Instant) {
        if self.down.is_some_and(|since| now - since > AWAY) {
            (self.position.paused, self.wanted_paused) = (true, None);
        }
        self.drop_load();
        if let Err(e) = self.open(Some(self.aim())) {
            self.retry(e, now);
        }
    }

    fn retry(&mut self, e: PlaybackError, now: Instant) {
        // A session may have opened before the failure.
        self.release();
        if e.outage() && now - *self.down.get_or_insert(now) < OUTAGE {
            self.waits = (self.waits + 1).min(5);
            self.retry_at = Some(now + BACKOFF * self.waits);
            self.update(Update::Reconnecting);
        } else if !e.outage() && e.may_pass() && self.attempts < ATTEMPTS {
            self.attempts += 1;
            self.retry_at = Some(now + BACKOFF * self.attempts);
        } else {
            self.fail(e);
        }
    }

    fn fail(&mut self, e: PlaybackError) {
        self.release();
        self.done = true;
        self.update(Update::Failed(e));
    }

    /// Sends the missed position once the server is back. `playedAt` lets it drop it for a newer one.
    fn send_late(&self) {
        let mut body = self.beat_body(None);
        body["playedAt"] = json!(now_ms());
        let (client, path, turn) = (self.client.clone(), self.state_path(), self.turn);
        std::thread::spawn(move || {
            for _ in 0..LATE_TRIES {
                std::thread::sleep(LATE);
                // Never under another account.
                if client.turn() != turn {
                    return;
                }
                if client.exchange(turn, "PUT", &path, Some(&body)).is_ok_and(|(status, bytes)| !refusal(status, &bytes).outage()) {
                    return;
                }
            }
        });
    }

    /// The last position, then the release.
    fn finish(&mut self) {
        // Also after a failed stretch, without a session.
        if self.beaten.is_some() {
            self.position.paused = true;
            let kept = self.kept.filter(|&kept| kept > self.position.seconds);
            self.position.seconds = kept.unwrap_or(self.position.seconds);
            // `playedAt` gets it saved where the server would otherwise skip a paused beat.
            if self.send_closing(kept.is_some()).is_err_and(|e| e.outage()) {
                self.send_late();
            }
            self.beaten = None;
        }
        self.release();
    }
}

#[cfg(test)]
mod tests;
