//! The player over the pages: one title at a time, from its session to its way out.

mod app;
mod controls;
mod freeze;
mod hold;
mod preview;
mod queue;
mod replay;
mod stalls;
mod stats;
mod view;

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fliks_core::api::Client;
use fliks_core::focus::Key;
use fliks_core::memory::{self, Memory, Picks};
use fliks_core::models::Media;
use fliks_core::playback::{Info, Marker, Notice, Playback, PlaybackError, Player, Position, Quality, Request, Status};
use fliks_core::profile::DeviceCaps;
use fliks_core::remote::{self, Asked, Load};
use fliks_core::tracks::{remembered_audio, remembered_subtitle};
use fliks_system::audio::DELAY_STEP;
use slint::{Timer, VecModel};

use crate::pages::report::Report;
use crate::pages::settings::raised;
use crate::prefs::{self, SubtitleStyle};
use crate::video::{Health, Video};
use crate::{PlayerChoice, StatLine};
use controls::{Action, Context, Controls, Menu, Watching, seek_step};
use freeze::Freeze;
use preview::Sheet;
pub use queue::{Queue, Queued};
use replay::replay_after;
use stalls::Stalls;

/// What to play: a film, or an episode of a series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub media: i64,
    pub episode: Option<i64>,
}

/// What the app has to do after a key or a tick.
pub enum Leave {
    Close,
    Next(Target),
    /// Another file of the same title.
    Version(i64),
    SignIn,
    /// Steps of the sound delay, which the app keeps by output.
    SoundDelay(i32),
    /// The quality to keep for what plays after.
    Quality(Option<String>),
    /// The subtitles' look, a Playback setting.
    Subtitles(SubtitleStyle),
    /// Night mode, the Sound setting, to the other side.
    Night,
    /// Clearer voices, likewise.
    Voices,
    /// A problem with what plays, and the reason's row.
    Report(Report, usize),
}

#[derive(Clone, Copy)]
enum More {
    Speed,
    Zoom,
    Chapters,
    Versions,
    Report,
}

/// A list stops at this many items in a row without a file.
const MISSING_IN_A_ROW: u8 = 3;
/// A lower quality offered and left alone goes after this.
const OFFERED: Duration = Duration::from_secs(20);

/// Why nothing plays.
pub enum Trouble {
    Failed(PlaybackError),
    Superseded,
}

/// Without a marker, the credits are the last seconds: the countdown's length, so nothing is cut.
const CREDITS: f64 = 10.0;
/// More than this after the credits is a scene, not the end of them.
const SCENE: f64 = 30.0;

pub const SPEEDS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
const NORMAL: usize = 2;

/// How often the statistics are read.
const STATS: Duration = Duration::from_secs(1);

/// The viewer's Playback settings the player acts on.
#[derive(Clone, Copy, Default)]
pub struct Habits {
    skip_intro: bool,
    skip_credits: bool,
    next_episode: bool,
    still_watching: bool,
    replay_subtitles: bool,
}

pub struct Session {
    /// Tells a late answer from the current player.
    pub id: u64,
    pub target: Target,
    /// The command that asked for it, until the picture shows.
    asked: Option<Asked>,
    /// `None` while the previous session is being released.
    playback: Option<Playback>,
    quality: Option<String>,
    /// The place asked for at the start, kept for a second try.
    pub start_at: Option<f64>,
    /// The saved place a resume of this title stepped back from.
    kept: Option<f64>,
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
    /// When the viewer paused, until they move or play.
    paused_at: Option<Instant>,
    /// The subtitles shown for a jump back: where they go off, and the track.
    replay: Option<(f64, usize)>,
    pub timer: Timer,
    pub picture_since: Option<Instant>,
    /// The pages' pictures are dropped.
    pub released: bool,
    /// Standby came while loading.
    held: bool,
    rows: Rc<VecModel<PlayerChoice>>,
    settings: Rc<VecModel<PlayerChoice>>,
    /// When the statistics were last read; `None` while they are hidden.
    pub stats: Option<Instant>,
    stat_lines: Rc<VecModel<StatLine>>,
    /// Where the chapters start on the bar.
    marks: Rc<VecModel<f32>>,
    /// The delay the player was last told, in tenths of a second; [`Memory`] keeps it.
    delay: i32,
    /// Milliseconds the output in use holds the sound back.
    pub sound_delay: i32,
    /// The subtitle and sound settings the lists show.
    pub style: SubtitleStyle,
    pub night: bool,
    pub voices: bool,
    /// A place in [`SPEEDS`]; this and `zoom` carry over to the next episode, like the player's own state.
    speed: usize,
    zoom: bool,
    habits: Habits,
    /// When it was asked for, for the start times in the log.
    since: Instant,
    watching: Watching,
    /// The episode ended and the next one waits for a key.
    ended: bool,
    /// "Are you still watching?": Stop has the focus rather than Continue.
    stop_focused: bool,
    skipped_intro: bool,
    skipped_credits: bool,
    stalls: Stalls,
    /// Since when a lower quality is offered.
    offer: Option<Instant>,
    /// It was offered for this title: not again.
    offered: bool,
    /// The lower quality taken from the offer, for this title only.
    lowered: Option<String>,
    /// The playlist this plays from.
    pub queue: Option<Rc<Queue>>,
    /// Items without a file passed to get here; `None` when this one was picked by hand.
    passed: Option<u8>,
    /// The file the page under the player expects this to be.
    pub likely_file: Option<i64>,
    /// The server takes problem reports.
    pub reportable: bool,
    /// The film was playing when the reasons were opened.
    resumes: bool,
    freeze: Freeze,
}

impl Session {
    pub fn new(id: u64, target: Target) -> Self {
        Self {
            id,
            target,
            asked: None,
            playback: None,
            quality: None,
            start_at: None,
            kept: None,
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
            paused_at: None,
            replay: None,
            timer: Timer::default(),
            picture_since: None,
            released: false,
            held: false,
            rows: Rc::default(),
            settings: Rc::default(),
            stats: None,
            stat_lines: Rc::default(),
            marks: Rc::default(),
            delay: 0,
            sound_delay: 0,
            style: SubtitleStyle::default(),
            night: false,
            voices: false,
            speed: NORMAL,
            zoom: false,
            habits: Habits::default(),
            since: Instant::now(),
            watching: Watching::new(Instant::now()),
            ended: false,
            stop_focused: false,
            skipped_intro: false,
            skipped_credits: false,
            stalls: Stalls::default(),
            offer: None,
            offered: false,
            lowered: None,
            queue: None,
            passed: None,
            likely_file: None,
            reportable: false,
            resumes: false,
            freeze: Freeze::default(),
        }
    }

    /// Takes over what the previous session of the same sitting had.
    pub fn continues(&mut self, old: &Session) {
        (self.speed, self.zoom, self.watching, self.stats) = (old.speed, old.zoom, old.watching, old.stats);
        self.queue = old.queue.clone();
        let listed = self.queue.as_ref().and_then(|q| q.after(old.target)).is_some_and(|q| q.target == self.target);
        self.passed = if old.target == self.target {
            old.passed
        } else {
            listed.then(|| old.passed.filter(|_| old.picture_since.is_none()).map_or(0, |n| n + 1))
        };
        let same_title = old.target.media == self.target.media;
        self.reportable = same_title && old.reportable;
        if same_title || self.queue.is_some() {
            self.controls = Controls::following();
        }
        if old.target == self.target {
            (self.offered, self.lowered) = (old.offered, old.lowered.clone());
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        client: Arc<Client>,
        caps: DeviceCaps,
        prefs: fliks_core::tracks::Prefs,
        habits: &prefs::Playback,
        memory: &Memory,
        status: Status,
        load: Load,
    ) {
        let Picks { audio, subtitle, .. } = memory.get(&key(&client, self.target.media));
        self.start_at = load.at;
        self.quality = self.lowered.clone().or_else(|| habits.quality.clone());
        let request = Request {
            wake: Some(|| drop(slint::invoke_from_event_loop(|| crate::app::with(crate::app::App::player_tick)))),
            media_id: self.target.media,
            episode_id: self.target.episode,
            start_at: load.at,
            file_id: load.file,
            paused: load.paused || self.held,
            audio: load.audio,
            subtitle: load.subtitle,
            status,
            prefs,
            quality: self.quality.clone(),
            saved_audio: audio,
            saved_subtitle: subtitle,
            kept: self.kept,
            likely_file: self.likely_file,
            queued: self.queue.as_ref().map(|q| q.after(self.target).is_some()),
            ..Request::default()
        };
        eprintln!("player: ok");
        self.trouble = None;
        self.habits = Habits {
            skip_intro: habits.skip_intro,
            skip_credits: habits.skip_credits,
            next_episode: habits.next_episode,
            still_watching: habits.still_watching,
            replay_subtitles: habits.replay_subtitles,
        };
        let playback = Playback::start(client, caps, request);
        playback.set_rate(SPEEDS[self.speed]);
        self.playback = Some(playback);
    }

    pub fn report(&self, status: Status) {
        self.playback.iter().for_each(|p| p.report(status.clone()));
    }

    pub fn taken_over(&self, sid: &str) {
        self.playback.iter().for_each(|p| p.taken_over(sid.into()));
    }

    /// The command whose title cannot be played.
    pub fn unanswered(&mut self) -> Option<Asked> {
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

    /// What follows: in a playlist its next item, else the show's next episode.
    fn next(&self) -> Option<Target> {
        if let Some(queue) = &self.queue {
            return queue.after(self.target).map(|q| q.target);
        }
        let next = self.playback.as_ref()?.info().next.as_ref()?;
        Some(Target { media: self.target.media, episode: Some(next.episode_id) })
    }

    /// What a list playing by itself goes on to when the item it reached no longer exists.
    fn skips(&self, error: &PlaybackError) -> Option<Target> {
        let gone = matches!(error, PlaybackError::FileMissing) && self.picture_since.is_none();
        let passes = gone && self.passed.is_some_and(|n| n + 1 < MISSING_IN_A_ROW);
        self.queue.as_ref().filter(|q| passes && q.autoplay)?.after(self.target).map(|q| q.target)
    }

    /// Whether what follows is played by itself, were someone watching.
    fn follows(&self) -> bool {
        self.queue.as_ref().map_or(self.habits.next_episode, |q| q.autoplay)
    }

    fn chains(&self) -> bool {
        self.follows() && !(self.habits.still_watching && self.watching.asks(Instant::now()))
    }

    /// Why what follows waits: 1 the setting, 2 nobody may be watching.
    pub(super) fn waits(&self) -> Option<i32> {
        (!self.chains()).then_some(if self.follows() { 2 } else { 1 })
    }

    fn chain(&mut self, next: Target) -> Leave {
        self.watching.chained();
        Leave::Next(next)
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
            next: self.next().is_some(),
            lower: self.offer.is_some(),
            settings: false,
        }
    }

    fn lower(&self) -> Option<Lighter> {
        lower(self.playback.as_ref()?.info(), self.quality.as_deref())
    }

    fn offers(&self, now: Instant, skip_shows: bool) -> bool {
        !self.offered && !skip_shows && self.stalls.many(now)
    }

    /// Someone pressed something: they are still there.
    pub fn watched(&mut self) {
        self.watching = Watching::new(Instant::now());
    }

    /// Moves events between the player and the session, and lets time pass.
    pub fn tick(&mut self, video: &mut Video, sheet_wanted: &mut Option<i64>) -> Option<Leave> {
        let now = Instant::now();
        let elapsed = now - std::mem::replace(&mut self.ticked, now);
        // The reasons closed, by any way: the film goes on where it was, with no step back.
        if self.resumes && !matches!(self.controls.menu, Some((Menu::Report, _))) {
            (self.resumes, self.paused_at) = (false, None);
            self.set_paused(video, false);
        }
        let playback = self.playback.as_mut()?;
        let mut ended = false;
        let notices = playback.sync(video);
        let (file, refused, kept) = (playback.info().file_id, playback.info().quality_refused, playback.info().kept);
        for notice in notices {
            match notice {
                Notice::Loading => {
                    // Where a jump asked before the picture starts from.
                    self.position.seconds = video.position().seconds;
                    eprintln!("player: loadfile {} ms", self.since.elapsed().as_millis());
                    (self.reopening, self.reconnecting) = (false, false);
                    // A new load shows the chosen subtitles already.
                    (self.replay, self.kept) = (None, kept);
                    if refused {
                        self.quality = None;
                    }
                    if file != self.sheet_file {
                        (self.sheet, self.sheet_file) = (None, file);
                        *sheet_wanted = Some(file);
                    }
                }
                Notice::Ended => ended = true,
                Notice::Reconnecting => self.reconnecting = true,
                Notice::Failed(PlaybackError::SignedOut) => return Some(Leave::SignIn),
                Notice::Failed(e) => match self.skips(&e) {
                    Some(next) => return Some(Leave::Next(next)),
                    None => self.failed(Trouble::Failed(e)),
                },
                Notice::Superseded => self.failed(Trouble::Superseded),
            }
        }
        if ended {
            let next = self.next().filter(|_| !self.controls.countdown.cancelled() && self.follows());
            return match next {
                Some(next) if self.chains() && self.controls.menu.is_none() => Some(self.chain(next)),
                Some(_) => {
                    self.controls.hide();
                    self.ended = true;
                    // Off the screen now: the backdrop takes its place, not mpv's black.
                    video.halt();
                    None
                }
                None => Some(Leave::Close),
            };
        }
        if !video.has_picture() || self.trouble.is_some() {
            self.stalls.disturbed(now);
            self.freeze.rest();
            return None;
        }
        if self.picture_since.is_none() {
            eprintln!("player: picture {} ms", self.since.elapsed().as_millis());
            self.picture_since = Some(now);
        }
        self.asked = None;
        self.position = video.position();
        if !video.seeking() && self.replay.is_some_and(|(end, _)| self.position.seconds >= end) {
            self.end_replay(video);
        }
        let away = self.reconnecting || self.reopening || self.playback.as_ref().is_some_and(Playback::unanswered);
        if away || video.seeking() || self.position.paused {
            self.stalls.disturbed(now);
            self.freeze.rest();
        } else {
            let stalled = video.stalled();
            self.stalls.tick(now, stalled);
            if stalled {
                self.freeze.rest();
            } else if self.freeze.tick(now, self.position.seconds) {
                log_freeze(self.position.seconds, &video.health());
            }
            // OK is the intro's while its button shows.
            let skip = self.context().skip && !self.controls.skip_dismissed();
            if self.offers(now, skip) && self.lower().is_some() {
                (self.offer, self.offered) = (Some(now), true);
            }
        }
        if self.offer.is_some_and(|at| now - at >= OFFERED) {
            self.offer = None;
        }
        let cx = self.context();
        let markers = self.playback.as_ref().map(|p| p.info().markers).unwrap_or_default();
        // A place only asked for is not reached: no marker acts on it.
        let reached = (!video.seeking()).then_some(cx.position);
        if self.habits.skip_intro && reached.is_some() && cx.skip && !self.skipped_intro && !self.controls.skip_dismissed() {
            self.skipped_intro = true;
            if let Some(intro) = markers.intro {
                self.seek_exact(video, intro.end_seconds);
            }
        }
        let outro = markers.outro;
        if self.habits.skip_credits
            && !self.skipped_credits
            && let Some(outro) = within(outro, reached)
        {
            self.skipped_credits = true;
            if cx.duration - outro.end_seconds > SCENE {
                self.seek_exact(video, outro.end_seconds);
            } else if let Some(next) = self.next().filter(|_| self.chains()) {
                return Some(self.chain(next));
            }
        }
        let credits = credits_start(outro, cx.duration);
        let near_end = self.next().is_some() && cx.duration > 0.0 && cx.position >= credits;
        let auto = self.chains();
        // The count waits while a list is open or a button has the focus.
        let held = self.position.paused || self.controls.menu.is_some() || self.controls.button.is_some();
        // Not ticked while seeking: a count cancelled stays so.
        if reached.is_some()
            && self.controls.countdown.tick(near_end, auto, held, elapsed)
            && let Some(next) = self.next()
        {
            return Some(self.chain(next));
        }
        if let Some(Action::Seek(to)) = self.controls.tick(now, self.position.paused) {
            self.viewer_seek(video, to);
        }
        None
    }

    /// A jump the viewer asks for, on the remote or a phone.
    fn viewer_seek(&mut self, video: &mut dyn Player, to: f64) {
        self.start_replay(video, to);
        self.seek(video, to);
    }

    fn seek_chapter(&mut self, video: &mut dyn Player, at: f64) {
        self.start_replay(video, at);
        self.seek_exact(video, at);
    }

    /// A short jump back shows the subtitles of what is seen again: before it, or its first lines are missed.
    fn start_replay(&mut self, video: &mut dyn Player, to: f64) {
        let may_show = self.habits.replay_subtitles && self.picture_since.is_some();
        let until = self.replay.map(|r| r.0);
        if let Some(end) = replay_after(until, self.position.seconds, to, may_show) {
            let track = self.replay.map(|r| r.1).or_else(|| self.playback.as_ref()?.show_replay(video));
            self.replay = track.map(|track| (end, track));
        }
    }

    fn end_replay(&mut self, video: &mut dyn Player) {
        if self.replay.take().is_some()
            && let Some(playback) = &self.playback
        {
            playback.end_replay(video);
        }
    }

    /// Any jump that is no short step back ends the replay.
    fn leaves_replay(&mut self, video: &mut dyn Player, to: f64) {
        if replay_after(self.replay.map(|r| r.0), self.position.seconds, to, false).is_none() {
            self.end_replay(video);
        }
    }

    fn seek(&mut self, video: &mut dyn Player, to: f64) {
        self.leaves_replay(video, to);
        video.seek(to);
        self.sought(to);
    }

    fn seek_exact(&mut self, video: &mut dyn Player, to: f64) {
        self.leaves_replay(video, to);
        video.seek_exact(to);
        self.sought(to);
    }

    /// The viewer, or the film's markers, went elsewhere.
    fn sought(&mut self, to: f64) {
        self.kept = None;
        if let Some(playback) = self.playback.as_mut() {
            playback.forget_kept();
        }
        self.moved(to);
    }

    fn moved(&mut self, to: f64) {
        if let Some(playback) = self.playback.as_mut() {
            playback.seeked(to);
        }
        self.position.seconds = to;
        self.paused_at = None;
        if self.playback.as_ref().and_then(|p| p.info().markers.intro).is_some_and(|m| to < m.start_seconds) {
            self.controls.rearm_skip();
        }
    }

    /// The card asks whether anyone still watches.
    fn asks(&self) -> bool {
        let card = self.ended || self.controls.countdown.offered();
        let covered = self.controls.menu.is_some() || self.controls.cursor.is_some() || self.trouble.is_some();
        card && !covered && self.waits() == Some(2)
    }

    /// While the credits still play, Play and Pause stay what they are.
    fn answers(&self, key: Key) -> bool {
        self.asks() && (self.ended || key != Key::PlayPause)
    }

    /// Every other button is the question's: none may count as watching before it is answered.
    fn answer(&mut self, key: Key, next: Option<Target>) -> Option<Leave> {
        match key {
            Key::Left => self.stop_focused = false,
            Key::Right => self.stop_focused = true,
            Key::Back => return Some(Leave::Close),
            Key::Ok if self.stop_focused => return Some(Leave::Close),
            Key::Ok | Key::PlayPause => {
                self.watched();
                return next.map(Leave::Next);
            }
            _ => {}
        }
        None
    }

    /// A phone answers the question only by starting something or seeking.
    fn heard(&mut self, action: &remote::Action) {
        if matches!(action, remote::Action::Next | remote::Action::Seek(_)) || !self.asks() {
            self.watched();
        }
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Drops where the arrows had taken the seek cursor, without going there.
    pub fn forget_cursor(&mut self) {
        self.controls.cursor = None;
    }

    pub fn key(&mut self, key: Key, client: &Client, memory: &mut Memory, video: &mut Video) -> Option<Leave> {
        if self.answers(key) {
            return self.answer(key, self.next());
        }
        if !self.asks() {
            self.watched();
        }
        if self.ended {
            return match key {
                Key::Ok | Key::PlayPause => self.next().map(Leave::Next),
                Key::Back => Some(Leave::Close),
                _ => None,
            };
        }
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
            let loaded = self.playback.as_ref().is_some_and(|p| p.info().file_id > 0);
            if loaded && let Some(to) = unseen_jump(key, self.position.seconds, self.context().duration) {
                self.sought(to);
            }
            return (key == Key::Back).then_some(Leave::Close);
        }
        self.position = video.position();
        let rows = self.choices();
        let cx = Context { settings: view::settings(&rows) > 0, ..self.context() };
        match self.controls.key(key, Instant::now(), cx, rows.len())? {
            Action::Close => return Some(Leave::Close),
            Action::Toggle => {
                self.set_paused(video, !self.position.paused);
            }
            Action::Seek(to) => self.viewer_seek(video, to),
            Action::SkipIntro => {
                if let Some(intro) = self.playback.as_ref()?.info().markers.intro {
                    self.seek_exact(video, intro.end_seconds);
                }
            }
            Action::Stats => {
                self.stats = if self.stats.is_some() { None } else { Some(Instant::now() - STATS) };
            }
            Action::Next => return self.next().map(Leave::Next),
            Action::Keep => self.offer = None,
            Action::Lower => {
                let row = self.lower().map(|l| l.row);
                self.offer = None;
                // For this film only: what the list would keep for later ones is dropped.
                self.choose(Menu::Quality, row?, client, memory, video);
                self.lowered = self.quality.clone();
            }
            Action::Open(menu) => {
                let current = self.choices().iter().position(|c| c.current).unwrap_or(0);
                self.controls.menu = Some((menu, current));
            }
            Action::Choose(Menu::Report, row) => {
                let file = Some(self.playback.as_ref()?.info().file_id).filter(|&id| id > 0);
                return Some(Leave::Report(Report { media: self.target.media, item: self.target.episode, file }, row));
            }
            Action::Choose(Menu::More, row) => match self.more().get(row).copied() {
                Some(More::Zoom) => {
                    self.zoom = !self.zoom;
                    video.set_zoom(self.zoom);
                    self.controls.menu = Some((Menu::More, row));
                }
                Some(item) => {
                    let menu = match item {
                        More::Chapters => Menu::Chapters,
                        More::Versions => Menu::Versions,
                        More::Report => Menu::Report,
                        _ => Menu::Speed,
                    };
                    if menu == Menu::Report {
                        self.resumes = !self.position.paused;
                        self.set_paused(video, true);
                    }
                    self.controls.open(menu);
                    let current = self.choices().iter().position(|c| c.current).unwrap_or(0);
                    self.controls.menu = Some((menu, current));
                }
                None => {}
            },
            Action::Choose(Menu::Speed, row) => {
                self.speed = row.min(SPEEDS.len() - 1);
                video.set_speed(SPEEDS[self.speed]);
                self.playback.iter().for_each(|p| p.set_rate(SPEEDS[self.speed]));
            }
            Action::Choose(Menu::Chapters, row) => {
                let at = self.playback.as_ref()?.info().chapters.get(row)?.start_seconds;
                self.seek_chapter(video, at);
            }
            Action::Choose(Menu::Versions, row) => {
                let info = self.playback.as_ref()?.info();
                let file = info.versions.get(row).map(|v| v.file_id).filter(|&id| id != info.file_id)?;
                return Some(Leave::Version(file));
            }
            Action::Choose(menu, row) if self.is_delay(menu, row) => {
                self.shift_subtitles(client, memory, video, -self.delay);
                self.controls.menu = Some((menu, row));
            }
            Action::Choose(menu, row) if self.is_sound_delay(menu, row) => {
                self.controls.menu = Some((menu, row));
                return Some(Leave::SoundDelay(-self.sound_delay / DELAY_STEP));
            }
            Action::Choose(menu, row) => {
                if let Some(leave) = comfort(self.playback.as_ref()?.info(), self.style, menu, row, None) {
                    self.controls.menu = Some((menu, row));
                    return Some(leave);
                }
                return self.choose(menu, row, client, memory, video);
            }
            Action::Adjust(menu, row, way) if self.is_delay(menu, row) => self.shift_subtitles(client, memory, video, way),
            Action::Adjust(menu, row, way) if self.is_sound_delay(menu, row) => return Some(Leave::SoundDelay(way)),
            Action::Adjust(menu, row, way) => return comfort(self.playback.as_ref()?.info(), self.style, menu, row, Some(way)),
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

    /// The row under the audio tracks.
    fn is_sound_delay(&self, menu: Menu, row: usize) -> bool {
        menu == Menu::Audio && self.playback.as_ref().is_some_and(|p| p.info().audio.len() == row)
    }

    /// `by` in tenths of a second.
    fn shift_subtitles(&mut self, client: &Client, memory: &mut Memory, video: &Video, by: i32) {
        let Some(track) = self.playback.as_ref().and_then(|p| track(p.info(), p.info().subtitle_index)) else { return };
        let delay = (self.delay + by).clamp(-600, 600);
        memory.change_later(&key(client, self.target.media), |p| p.set_delay(track, delay));
        self.follow_delay(client, memory, video);
    }

    /// Gives the player the delay kept for the track on screen.
    pub fn follow_delay(&mut self, client: &Client, memory: &Memory, video: &Video) {
        let Some(info) = self.playback.as_ref().map(Playback::info) else { return };
        let picks = memory.get(&key(client, self.target.media));
        let shown = self.replay.map(|r| r.1).or(info.subtitle_index);
        if let Some(seconds) = newly_kept(&mut self.delay, info, shown, &picks) {
            video.set_subtitle_delay(seconds);
        }
    }

    /// What the More menu holds for this file.
    fn more(&self) -> Vec<More> {
        let Some(info) = self.playback.as_ref().map(Playback::info) else { return Vec::new() };
        let mut rows = vec![More::Speed, More::Zoom];
        rows.extend((info.chapters.len() > 1).then_some(More::Chapters));
        rows.extend((info.versions.len() > 1).then_some(More::Versions));
        // Last.
        rows.extend(self.reportable.then_some(More::Report));
        rows
    }

    /// A command of another app, once a picture shows; the error is what that app is told.
    pub fn command(
        &mut self,
        action: remote::Action,
        client: &Client,
        memory: &mut Memory,
        video: &mut Video,
    ) -> Result<Option<Leave>, &'static str> {
        self.heard(&action);
        if self.ended && action == remote::Action::Next {
            return self.next().map(|n| Some(Leave::Next(n))).ok_or("no_next");
        }
        if let remote::Action::Seek(to) = action
            && !video.has_picture()
            && !self.ended
            && self.playback.is_some()
            && self.trouble.is_none()
        {
            self.sought(within_title(to, self.context().duration));
            return Ok(None);
        }
        let playback = self.playback.as_ref().filter(|_| video.has_picture() && self.trouble.is_none()).ok_or("no_player")?;
        let info = playback.info();
        let (menu, row) = match action {
            remote::Action::Next => return self.next().map(|n| Some(Leave::Next(n))).ok_or("no_next"),
            remote::Action::Seek(to) => {
                self.viewer_seek(video, within_title(to, self.context().duration));
                return Ok(None);
            }
            remote::Action::Play | remote::Action::Pause | remote::Action::Toggle => {
                let paused = match action {
                    remote::Action::Toggle => !video.position().paused,
                    action => action == remote::Action::Pause,
                };
                self.set_paused(video, paused);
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
            | remote::Action::Listen(_)
            | remote::Action::Browse { .. }
            | remote::Action::Stop
            | remote::Action::Volume(_)
            | remote::Action::Mute(_)
            | remote::Action::Key(_)
            | remote::Action::Text { .. } => return Err("no_player"),
        };
        Ok(self.choose(menu, row, client, memory, video))
    }

    fn choose(&mut self, menu: Menu, row: usize, client: &Client, memory: &mut Memory, video: &mut Video) -> Option<Leave> {
        let playback = self.playback.as_mut()?;
        let title = key(client, self.target.media);
        let stored = match menu {
            Menu::Audio => {
                let track = playback.info().audio.get(row)?;
                let value = remembered_audio(track);
                playback.select_audio(video, row);
                memory.change(&title, |p| p.audio = Some(value))
            }
            Menu::Subtitles => {
                let index = picked(playback.info(), row)?;
                let value = remembered_subtitle(index.and_then(|i| playback.info().subtitles.get(i)));
                playback.select_subtitle(index);
                self.replay = None;
                memory.change(&title, |p| p.subtitle = Some(value))
            }
            Menu::Quality => {
                (self.offer, self.stalls) = (None, Stalls::default());
                let rungs = playback.info().qualities.clone();
                return Some(self.pick_quality(row, &rungs));
            }
            // Handled where the key is.
            Menu::More | Menu::Speed | Menu::Chapters | Menu::Versions | Menu::Report => return None,
        };
        if let Err(e) = stored {
            eprintln!("cannot remember the choice: {e}");
        }
        None
    }

    /// Row 0 is automatic, then the rungs as listed.
    fn pick_quality(&mut self, row: usize, rungs: &[Quality]) -> Leave {
        let quality = row.checked_sub(1).and_then(|i| rungs.get(i)).map(|q| q.id.clone());
        self.reopening = quality != self.quality;
        (self.quality, self.lowered) = (quality, None);
        if let Some(playback) = &mut self.playback {
            playback.select_quality(self.quality.clone());
        }
        // Row 1 is the best quality: kept as none, so every title gets its own best.
        Leave::Quality(self.quality.clone().filter(|_| row > 1))
    }
}

/// A row of the quality list, and whether it bears the name of the one playing.
#[derive(Debug, PartialEq)]
struct Lighter {
    row: usize,
    same_name: bool,
}

/// The first rung under the one playing that is truly lighter; `picked` is none on automatic.
fn lower(info: &Info, picked: Option<&str>) -> Option<Lighter> {
    let rungs = &info.qualities;
    let place = |id: &str| rungs.iter().position(|q| q.id == id);
    let playing = picked.and_then(place).or_else(|| info.quality.as_deref().and_then(place));
    let at = playing.or(info.direct_play.then_some(0))?;
    let now = rungs.get(at)?;
    // A lighter version of the same size may weigh more than a smaller one above it.
    let lighter = |q: &Quality| q.total_bitrate_bps > 0 && q.total_bitrate_bps < now.total_bitrate_bps;
    let next = at + 1 + rungs.get(at + 1..)?.iter().position(lighter)?;
    // Row 0 is automatic.
    Some(Lighter { row: next + 1, same_name: rungs[next].label == now.label })
}

/// `duration` is 0 while unknown.
fn within_title(to: f64, duration: f64) -> f64 {
    if duration > 0.0 { to.clamp(0.0, duration) } else { to.max(0.0) }
}

/// Where a jump button leads before there is a picture: the last one asked wins.
fn unseen_jump(key: Key, from: f64, duration: f64) -> Option<f64> {
    let way = match key {
        Key::Left | Key::Rewind => -1.0,
        Key::Right | Key::Forward => 1.0,
        _ => return None,
    };
    Some(within_title(from + way * seek_step(0), duration - 1.0))
}

/// Where the next episode is offered from.
fn credits_start(outro: Option<Marker>, duration: f64) -> f64 {
    outro.map_or(duration - CREDITS, |m| m.start_seconds)
}

/// The marker the film is in; `at` is none while the place is only asked for.
fn within(marker: Option<Marker>, at: Option<f64>) -> Option<Marker> {
    marker.filter(|m| at.is_some_and(|at| at >= m.start_seconds && at < m.end_seconds))
}

/// What a delay is kept under: it belongs to one file.
fn track(info: &Info, index: Option<usize>) -> Option<String> {
    let sub = info.subtitles.get(index?)?;
    Some(format!("{}/{}", info.file_id, sub.key()))
}

/// The seconds to tell the player when the track on screen wants another delay than `told`.
fn newly_kept(told: &mut i32, info: &Info, shown: Option<usize>, picks: &Picks) -> Option<f64> {
    let delay = track(info, shown).map_or(0, |t| picks.delay(&t));
    (delay != std::mem::replace(told, delay)).then(|| f64::from(delay) / 10.0)
}

/// The track a row of the subtitle list picks; `None` for a setting's row, gone since.
fn picked(info: &Info, row: usize) -> Option<Option<usize>> {
    let index = row.checked_sub(1);
    index.is_none_or(|i| i < info.subtitles.len()).then_some(index)
}

/// The first of the look rows (size, colour, edge, background, height, top), for a track they apply to.
fn look_row(info: &Info) -> Option<usize> {
    info.plain_subtitle().then(|| info.subtitles.len() + 2)
}

/// A margin after a press; OK goes round.
fn stepped(margin: u32, max: u32, way: Option<i32>) -> u32 {
    match way {
        Some(way) => raised(margin, way, max),
        None if margin >= max => 0,
        None => raised(margin, 1, max),
    }
}

/// What a key on a row of a setting asks of the app; `way` is Left or Right, `None` is OK.
fn comfort(info: &Info, style: SubtitleStyle, menu: Menu, row: usize, way: Option<i32>) -> Option<Leave> {
    // Under the sound delay.
    if menu == Menu::Audio {
        let switches = [Leave::Night, Leave::Voices];
        return switches.into_iter().nth(row.checked_sub(info.audio.len() + 1)?).filter(|_| way.is_none());
    }
    // OK has one way only, so it goes round.
    let step = |at: usize, len: usize| way.map_or_else(|| (at + 1) % len, |way| at.saturating_add_signed(way as isize).min(len - 1));
    let mut next = style;
    match row.checked_sub(look_row(info).filter(|_| menu == Menu::Subtitles)?)? {
        0 => next.size = step(style.size, prefs::SIZES.len()),
        1 => next.color = step(style.color, prefs::COLORS.len()),
        2 => next.edge = step(style.edge, prefs::EDGES.len()),
        3 => next.background = step(style.background, prefs::BACKGROUNDS.len()),
        4 => next.margin = stepped(style.margin, prefs::MARGIN_MAX, way),
        5 => next.top = stepped(style.top, prefs::TOP_MAX, way),
        _ => return None,
    }
    (next != style).then_some(Leave::Subtitles(next))
}

/// What may say why, and no name of what played.
fn log_freeze(position: f64, health: &Health) {
    let decoder = health.decoder.as_deref().unwrap_or("software");
    eprintln!(
        "player: picture frozen at {position:.0} s, decoder {decoder}, {}x{}, {} frames dropped, {:.1} s in cache",
        health.width, health.height, health.dropped, health.buffer
    );
}

fn key(client: &Client, media: i64) -> String {
    memory::key(&client.server().unwrap_or_default(), client.user().map(|u| u.id), media)
}

#[cfg(test)]
mod tests {
    use fliks_core::tracks::Subtitle;

    use super::*;

    fn with(subtitle: Subtitle) -> Info {
        Info { direct_play: true, subtitles: vec![subtitle], subtitle_index: Some(0), ..Info::default() }
    }

    /// The style after a key on the look row `row` places under the size one.
    fn pressed(info: &Info, style: SubtitleStyle, row: usize, way: Option<i32>) -> Option<SubtitleStyle> {
        match comfort(info, style, Menu::Subtitles, 3 + row, way)? {
            Leave::Subtitles(style) => Some(style),
            _ => None,
        }
    }

    #[test]
    fn a_marker_acts_only_where_the_film_is() {
        let outro = Some(Marker { start_seconds: 280.0, end_seconds: 300.0 });
        assert_eq!(within(outro, Some(290.0)), outro);
        assert_eq!(within(outro, None), None, "only asked for");
        assert_eq!(within(outro, Some(200.0)), None);
    }

    #[test]
    fn the_look_of_a_text_subtitle_is_changed_from_its_list() {
        let text = with(Subtitle { codec: "subrip".into(), ..Subtitle::default() });
        assert_eq!(look_row(&text), Some(3), "after Off, the track and the delay");
        let style = SubtitleStyle::default();
        let size = |at, way| pressed(&text, SubtitleStyle { size: at, ..style }, 0, way).map(|s| s.size);
        assert_eq!((size(4, Some(1)), size(4, Some(-1))), (Some(5), Some(3)));
        assert_eq!((size(6, Some(1)), size(6, None)), (None, Some(0)), "arrows stop, OK goes round");
        assert_eq!(pressed(&text, style, 1, Some(1)).map(|s| s.color), Some(1));
        assert_eq!(pressed(&text, style, 2, None).map(|s| s.edge), Some(2));
        assert_eq!(pressed(&text, style, 3, None).map(|s| s.background), Some(1));
        let height = |margin, way| pressed(&text, SubtitleStyle { margin, ..style }, 4, way).map(|s| s.margin);
        assert_eq!((height(5, Some(1)), height(0, Some(-1)), height(20, None)), (Some(10), None, Some(0)));
        let top = |at, way| pressed(&text, SubtitleStyle { top: at, ..style }, 5, way).map(|s| s.top);
        assert_eq!((top(5, Some(1)), top(15, Some(1)), top(15, None)), (Some(10), None, Some(0)));
        assert_eq!(pressed(&text, style, 6, None), None, "no such row");
        assert_eq!(look_row(&with(Subtitle { image: true, ..Subtitle::default() })), None, "a picture has its own look");
    }

    #[test]
    fn a_kept_delay_comes_back_on_resume_for_its_file_only() {
        let file = std::env::temp_dir().join(format!("fliks-tv-delay-{}.json", std::process::id()));
        // Two episodes, the same stream number in each.
        let episode = |file_id| Info { file_id, ..with(Subtitle { stream_index: Some(3), ..Subtitle::default() }) };
        let mut memory = Memory::open(file.clone());
        memory.change("s#1", |p| p.set_delay(track(&episode(9), Some(0)).unwrap(), 7)).unwrap();
        let picks = Memory::open(file.clone()).get("s#1");
        let mut told = Session::new(1, Target { media: 1, episode: None }).delay;
        assert_eq!(newly_kept(&mut told, &episode(9), Some(0), &picks), Some(0.7));
        assert_eq!(newly_kept(&mut told, &episode(9), Some(0), &picks), None, "told once");
        assert_eq!(newly_kept(&mut told, &episode(11), Some(0), &picks), Some(0.0));
        assert_eq!(newly_kept(&mut told, &Info::default(), None, &picks), None, "subtitles off");
        let off = Info { subtitle_index: None, ..episode(9) };
        assert_eq!(newly_kept(&mut told, &off, Some(0), &picks), Some(0.7), "a replay has its track's delay");
        std::fs::remove_file(file).unwrap();
    }

    /// The engine's answer for a 4K HDR film.
    fn film_4k(playing: &str) -> Info {
        let rungs = [
            ("original", "4K", 30_000_000),
            ("eco-2160p-hdr", "4K", 12_000_000),
            ("1080p-hdr", "1080p", 5_700_000),
            ("eco-1080p-hdr", "1080p", 2_400_000),
            ("720p-hdr", "720p", 2_900_000),
        ];
        let qualities = rungs.map(|(id, label, total_bitrate_bps)| Quality {
            id: id.into(),
            label: label.into(),
            total_bitrate_bps,
            ..Default::default()
        });
        Info { qualities: qualities.to_vec(), quality: Some(playing.into()), ..Info::default() }
    }

    #[test]
    fn the_offer_is_truly_lighter_and_says_so_under_the_same_name() {
        let offer = |playing| lower(&film_4k(playing), None);
        assert_eq!(offer("original"), Some(Lighter { row: 2, same_name: true }));
        assert_eq!(offer("eco-2160p-hdr"), Some(Lighter { row: 3, same_name: false }));
        assert_eq!(offer("eco-1080p-hdr"), None, "the 720p under it is heavier");
        assert_eq!(lower(&film_4k("original"), Some("1080p-hdr")).map(|l| l.row), Some(4), "the one picked");
        assert_eq!(lower(&Info::default(), None), None, "no list");
        let as_it_is = Info { quality: None, direct_play: true, ..film_4k("original") };
        assert_eq!(lower(&as_it_is, None).map(|l| l.row), Some(2));
    }

    #[test]
    fn a_title_is_offered_a_lower_quality_once() {
        let target = Target { media: 1, episode: Some(2) };
        let mut old = Session::new(1, target);
        (old.offered, old.lowered) = (true, Some("480p".into()));
        let mut again = Session::new(2, target);
        again.continues(&old);
        assert!(again.offered, "a retry or another version of the same one");
        assert_eq!(again.lowered.as_deref(), Some("480p"));
        let mut next = Session::new(3, Target { media: 1, episode: Some(3) });
        next.continues(&old);
        assert!(!next.offered && next.lowered.is_none());
        again.pick_quality(0, &[]);
        assert!(again.lowered.is_none(), "a pick from the list replaces it");
    }

    #[test]
    fn the_offer_waits_for_the_skip_button_to_go() {
        let (mut session, now) = (Session::new(1, Target { media: 1, episode: None }), Instant::now());
        for i in 0..3 {
            let at = now + Duration::from_secs(i * 10);
            session.stalls.tick(at, true);
            session.stalls.tick(at, false);
        }
        let later = now + Duration::from_secs(60);
        assert!(!session.offers(later, true));
        assert!(session.offers(later, false), "no new stall needed");
    }

    #[test]
    fn a_button_starts_the_count_of_still_watching_again() {
        let mut session = Session::new(1, Target { media: 1, episode: None });
        (0..3).for_each(|_| session.watching.chained());
        assert!(session.watching.asks(Instant::now()));
        session.watched();
        assert!(!session.watching.asks(Instant::now()));
    }

    #[test]
    fn an_unanswered_question_lets_the_box_turn_off() {
        use crate::app::standby::{running, sleep_due};

        let mut session = Session::new(1, Target { media: 1, episode: Some(2) });
        (session.habits.next_episode, session.habits.still_watching) = (true, true);
        (0..3).for_each(|_| session.watching.chained());
        session.ended = true;
        assert!(session.asks());
        assert!(session.answer(Key::Right, None).is_none() && session.asks(), "the question stays");
        assert!(session.answer(Key::Up, None).is_none() && session.asks());
        // What the idle rule reads: nothing plays, so its delay runs out.
        let plays = running(session.runs(), false).0;
        let idle = |minutes: u64| Duration::from_secs(minutes * 60);
        assert!(!sleep_due(120, plays, idle(119)) && sleep_due(120, plays, idle(120)));
        assert!(!sleep_due(0, plays, idle(600)), "set to never, the box stays on");
    }

    /// A session whose card asks during the credits.
    fn asking() -> Session {
        let mut session = Session::new(1, Target { media: 1, episode: Some(2) });
        (session.habits.next_episode, session.habits.still_watching) = (true, true);
        (0..3).for_each(|_| session.watching.chained());
        session.controls.countdown.tick(true, false, false, Duration::from_secs(1));
        assert!(session.asks());
        session
    }

    #[test]
    fn continue_starts_the_next_episode_and_stop_or_back_close() {
        let next = Some(Target { media: 1, episode: Some(3) });
        for key in [Key::Ok, Key::PlayPause] {
            assert!(matches!(asking().answer(key, next), Some(Leave::Next(t)) if t.episode == Some(3)));
        }
        assert!(matches!(asking().answer(Key::Back, next), Some(Leave::Close)));
        let mut session = asking();
        session.answer(Key::Right, next);
        assert!(matches!(session.answer(Key::Ok, next), Some(Leave::Close)));
    }

    #[test]
    fn play_and_pause_stay_themselves_during_the_credits() {
        let mut session = asking();
        assert!(!session.answers(Key::PlayPause) && session.answers(Key::Ok));
        session.ended = true;
        assert!(session.answers(Key::PlayPause));
    }

    #[test]
    fn a_phone_answers_only_by_starting_or_seeking() {
        use remote::Action;

        let mut session = asking();
        [Action::Pause, Action::Play, Action::Toggle, Action::Audio(0)].iter().for_each(|a| session.heard(a));
        assert!(session.asks(), "the question holds");
        session.heard(&Action::Seek(1.0));
        assert!(!session.asks());
    }

    #[test]
    fn jumps_before_the_picture_add_up_and_stay_inside_the_title() {
        let first = unseen_jump(Key::Forward, 100.0, 3000.0).unwrap();
        assert_eq!(unseen_jump(Key::Right, first, 3000.0), Some(120.0));
        assert_eq!(unseen_jump(Key::Left, 5.0, 3000.0), Some(0.0));
        assert_eq!(unseen_jump(Key::Forward, 2995.0, 3000.0), Some(2999.0));
        assert_eq!(unseen_jump(Key::Ok, 100.0, 3000.0), None);
    }

    #[test]
    fn a_row_that_is_gone_picks_nothing() {
        let info = with(Subtitle::default());
        assert_eq!((picked(&info, 0), picked(&info, 1)), (Some(None), Some(Some(0))));
        assert_eq!((picked(&info, 2), picked(&info, 3)), (None, None), "delay and size, not Off");
    }

    #[test]
    fn the_sound_switches_are_under_the_sound_delay() {
        let info = Info { audio: vec![Default::default(); 2], ..Info::default() };
        let pressed = |row, way| comfort(&info, SubtitleStyle::default(), Menu::Audio, row, way);
        assert!(matches!(pressed(3, None), Some(Leave::Night)));
        assert!(matches!(pressed(4, None), Some(Leave::Voices)));
        assert!(pressed(2, None).is_none(), "that one is the delay");
        assert!(pressed(3, Some(1)).is_none());
    }

    #[test]
    fn a_playlist_goes_on_to_its_next_item_and_stops_after_the_last() {
        let item = |media| Queued { target: Target { media, episode: None }, name: String::new(), episode: None };
        let list = |autoplay| Rc::new(Queue { items: (1..=5).map(item).collect(), autoplay });
        let picked = |media, autoplay| {
            let mut session = Session::new(1, item(media).target);
            session.queue = Some(list(autoplay));
            session
        };
        // What a "next" hands over, the phone's included: it comes with a command and no list.
        let after = |old: &Session| {
            let mut session = Session::new(2, old.next().expect("something follows"));
            session.asked = Some(Asked { id: String::new(), turn: 0 });
            session.continues(old);
            session
        };
        assert_eq!(picked(1, true).next(), Some(item(2).target));
        assert_eq!(picked(5, true).next(), None);
        assert_eq!(picked(1, true).skips(&PlaybackError::FileMissing), None, "picked by hand");

        let mut first = picked(1, true);
        first.picture_since = Some(Instant::now());
        let second = after(&first);
        assert_eq!(second.next(), Some(item(3).target), "the list goes with it");
        assert_eq!(second.skips(&PlaybackError::FileMissing), Some(item(3).target), "gone");
        assert_eq!(second.skips(&PlaybackError::Unplayable), None);
        let third = after(&second);
        assert_eq!(third.skips(&PlaybackError::FileMissing), Some(item(4).target));
        assert_eq!(after(&third).skips(&PlaybackError::FileMissing), None, "several in a row");

        let mut held = picked(1, false);
        held.picture_since = Some(Instant::now());
        held.habits.next_episode = true;
        assert!(!held.follows() && held.waits() == Some(1));
        assert_eq!(after(&held).skips(&PlaybackError::FileMissing), None, "the list waits");

        // The list's own choice, whatever the setting says of episodes.
        assert!(first.follows() && first.chains());
        let mut shown = after(&first);
        shown.picture_since = Some(Instant::now());
        assert_eq!(shown.skips(&PlaybackError::FileMissing), None, "lost while playing");
    }
}
