//! The player over the pages: one title at a time, from its session to its way out.

mod app;
mod controls;
mod freeze;
mod hold;
mod live;
mod preview;
mod queue;
mod stalls;
mod stats;
mod view;

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fliks_core::api::Client;
use fliks_core::focus::Key;
use fliks_core::memory::{self, Memory, Picks};
use fliks_core::models::Media;
use fliks_core::party::drive::Wish;
use fliks_core::playback::{Info, Marker, NextEpisode, Notice, Playback, PlaybackError, Player, Position, Quality, Request, Status};
use fliks_core::profile::DeviceCaps;
use fliks_core::remote::{self, Asked, Load};
use fliks_core::tracks::{remembered_audio, remembered_subtitle};
use fliks_system::audio::DELAY_STEP;
use slint::{Image, Timer, VecModel};

use crate::pages::report::Report;
use crate::pages::settings::raised;
use crate::prefs::{self, SubtitleStyle};
use crate::video::{Health, Video};
use crate::{Message, PlayerChoice, StatLine};
use controls::{Action, Context, Controls, Menu, Watching, seek_step};
use freeze::Freeze;
pub use live::Live;
use preview::Sheet;
use queue::Aside;
pub use queue::{AGAIN, Ahead, Queue, Queued};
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
    /// Past something with no file, which stays where it is listed.
    Missing(Target),
    /// Another file of the same title.
    Version(i64),
    SignIn,
    /// Asked of the watch party, whose answer moves the player; none: the title ended.
    Party(Option<Wish>),
    /// The party's panel over the film.
    PartyPanel,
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
    /// The queue's panel, over the picture.
    Queue,
    Toast(Message),
}

#[derive(Clone, Copy)]
enum More {
    Quality,
    Queue,
    Speed,
    Zoom,
    Chapters,
    Versions,
    Report,
    Stats,
    Party,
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
    /// Of the chapters seen in their list, once decoded.
    pictures: Vec<Option<Image>>,
    /// Another quality was asked for and its load has not come yet.
    reopening: bool,
    /// Waiting for the server to answer again.
    reconnecting: bool,
    position: Position,
    ticked: Instant,
    /// When the viewer paused, until they move or play.
    paused_at: Option<Instant>,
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
    /// The account's queue, which goes before what the playlist or the show would play.
    pub ahead: Option<Rc<Ahead>>,
    /// While a queued title plays, what follows in the show or playlist it came before.
    aside: Option<Aside>,
    /// Queue rows skipped or without a file: not offered again in this sitting.
    gone: Vec<i64>,
    /// The queue row to remove once this session is released.
    pub left: Option<(i64, i64)>,
    /// Items without a file passed to get here; `None` when this one was picked by hand.
    passed: Option<u8>,
    /// The last title of the sitting that showed a picture before this one.
    played: Option<Target>,
    /// The file the page under the player expects this to be.
    pub likely_file: Option<i64>,
    /// The server takes problem reports.
    pub reportable: bool,
    /// The film was playing when the reasons were opened.
    resumes: bool,
    freeze: Freeze,
    /// A watch party holds the transport: what is asked goes to it.
    pub party: bool,
    /// Set when this is a live channel: it then answers for the ticks, the keys and the drawing.
    pub live: Option<Box<Live>>,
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
            pictures: Vec::new(),
            reopening: false,
            reconnecting: false,
            position: Position::default(),
            ticked: Instant::now(),
            paused_at: None,
            timer: Timer::default(),
            picture_since: None,
            released: false,
            held: false,
            rows: Rc::default(),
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
            ahead: None,
            aside: None,
            gone: Vec::new(),
            left: None,
            passed: None,
            played: None,
            likely_file: None,
            reportable: false,
            resumes: false,
            freeze: Freeze::default(),
            party: false,
            live: None,
        }
    }

    /// Takes over what the previous session of the same sitting had.
    pub fn continues(&mut self, old: &Session) {
        (self.speed, self.zoom, self.watching, self.stats) = (old.speed, old.zoom, old.watching, old.stats);
        self.gone = old.gone.clone();
        self.party = old.party;
        self.played = old.picture_since.map(|_| old.target).or(old.played);
        let again = old.target == self.target;
        let listed = old.queue.as_ref().is_some_and(|q| q.items.iter().any(|i| i.target == self.target));
        let show = |q: &Queued| q.target.media == self.target.media;
        let same_show = old.queue.is_none()
            && self.target.episode.is_some()
            && match &old.aside {
                Some(Aside::Next(next)) => next.as_ref().is_some_and(show),
                Some(Aside::After(left)) => left.media == self.target.media,
                None => old.target.media == self.target.media,
            };
        let queued = old.ahead.as_ref().and_then(|a| a.rows.iter().map(|(_, q)| q).find(|q| q.target == self.target));
        let context = old.aside.is_some() || old.queue.is_some() || old.target.episode.is_some();
        // A queued title leaves the list or the show waiting, unless it is further on in it.
        if again {
            (self.queue, self.aside) = (old.queue.clone(), old.aside.clone());
        } else if context && queued.is_some_and(|q| !old.moves_on_to(q)) {
            (self.queue, self.aside) = (old.queue.clone(), Some(old.set_aside()));
        } else if listed || same_show {
            self.queue = old.queue.clone();
        }
        let queued = queued.is_some();
        let followed = old.next() == Some(self.target) && (old.queue.is_some() || queued);
        self.passed =
            if again { old.passed } else { followed.then(|| old.passed.filter(|_| old.picture_since.is_none()).map_or(0, |n| n + 1)) };
        let same_title = old.target.media == self.target.media;
        self.reportable = same_title && old.reportable;
        if same_title || self.queue.is_some() || followed {
            self.controls = Controls::following();
        }
        if again {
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
            queued: self.has_next_known(),
            ..Request::default()
        };
        eprintln!("player: ok");
        self.trouble = None;
        self.habits = Habits {
            skip_intro: habits.skip_intro,
            skip_credits: habits.skip_credits,
            next_episode: habits.next_episode,
            still_watching: habits.still_watching,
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

    /// What the playlist or the show plays after this, the queue aside.
    fn context_next(&self) -> Option<Cow<'_, Queued>> {
        match &self.aside {
            Some(Aside::Next(next)) => return next.as_ref().map(Cow::Borrowed),
            Some(Aside::After(_)) => return None,
            None => {}
        }
        if let Some(queue) = &self.queue {
            return queue.after(self.target).map(Cow::Borrowed);
        }
        let next = self.playback.as_ref()?.info().next.as_ref()?;
        let name = self.title.as_ref().map_or_else(String::new, |t| t.title.clone());
        Some(Cow::Owned(Queued::episode(self.target.media, name, next)))
    }

    /// Whether the queued title is further on in what this was going through.
    fn moves_on_to(&self, queued: &Queued) -> bool {
        let number = |q: &Queued| q.episode.as_ref().map(|&(season, number, _)| (season, number));
        self.context_next().is_some_and(|next| {
            let later = next.target.media == queued.target.media && number(queued) > number(&next);
            next.target == queued.target || self.queue.is_none() && later
        })
    }

    fn set_aside(&self) -> Aside {
        match (self.context_next(), &self.aside) {
            (Some(next), _) => Aside::Next(Some(next.into_owned())),
            (None, Some(aside)) => aside.clone(),
            (None, None) => {
                let loading = !self.playback.as_ref().is_some_and(|p| p.info().file_id > 0);
                let unknown = loading && self.queue.is_none() && self.target.episode.is_some();
                if unknown { Aside::After(self.target) } else { Aside::Next(None) }
            }
        }
    }

    /// The episode a queued title came before, when its next one is still to be found.
    pub fn unresolved(&self) -> Option<Target> {
        match self.aside {
            Some(Aside::After(left)) => Some(left),
            _ => None,
        }
    }

    /// What follows [`Session::unresolved`]; `None` when what plays is already past it.
    pub fn resolve(&mut self, found: Option<(String, Option<NextEpisode>)>) {
        let Some(left) = self.unresolved() else { return };
        self.aside = found.map(|(name, next)| Aside::Next(next.map(|n| Queued::episode(left.media, name, &n))));
        self.tell_queued();
    }

    fn queued_next(&self) -> Option<&Queued> {
        self.ahead.as_ref()?.first(self.target, &self.gone)
    }

    /// The one rule for what follows: the account's queue, else the playlist or the show.
    fn upnext(&self) -> Option<Cow<'_, Queued>> {
        self.queued_next().map(Cow::Borrowed).or_else(|| self.context_next())
    }

    fn next(&self) -> Option<Target> {
        // The party's programme says what follows.
        if self.party {
            return None;
        }
        self.upnext().map(|q| q.target)
    }

    /// Whether something follows, for the server; `None` leaves it to the show's episodes.
    fn has_next_known(&self) -> Option<bool> {
        let listed = self.queued_next().is_some() || matches!(self.aside, Some(Aside::Next(_))) || self.queue.is_some();
        listed.then(|| self.next().is_some())
    }

    /// What playing by itself goes on to when the item it reached has no file.
    fn skips(&self, error: &PlaybackError) -> Option<Target> {
        let gone = matches!(error, PlaybackError::FileMissing) && self.picture_since.is_none();
        let passes = gone && self.passed.is_some_and(|n| n + 1 < MISSING_IN_A_ROW);
        if !(passes && self.follows()) {
            return None;
        }
        let next = self.next()?;
        // A list never plays a title twice in a row, rows without a file aside.
        match &self.queue {
            Some(list) if self.queued_next().is_none() && self.played == Some(next) => list.after(next).map(|q| q.target),
            _ => Some(next),
        }
    }

    /// Whether what follows is played by itself, were someone watching: always for the queue.
    fn follows(&self) -> bool {
        self.queued_next().is_some() || self.queue.as_ref().map_or(self.habits.next_episode, |q| q.autoplay)
    }

    /// The queue row of what plays.
    fn row(&self) -> Option<(i64, i64)> {
        let ahead = self.ahead.as_ref()?;
        Some((ahead.list, ahead.row_of(self.target)?))
    }

    /// How many titles of the queue wait behind what plays.
    fn waiting(&self) -> usize {
        self.ahead.iter().flat_map(|a| &a.rows).filter(|(_, q)| q.target != self.target).count()
    }

    pub fn is_queued(&self) -> bool {
        self.row().is_some()
    }

    /// The viewer moves on from a queued title: it leaves the queue.
    pub fn pass(&mut self, next: Target) {
        if next != self.target
            && let Some(row) = self.row()
        {
            self.left = Some(row);
        }
        self.put_by(next);
    }

    /// Another title over a queued one: it stays in the queue and no longer follows by itself.
    pub fn put_by(&mut self, next: Target) {
        if next != self.target
            && let Some((_, row)) = self.row()
        {
            self.gone.push(row);
        }
    }

    /// The account's queue as just read, `None` when it has none.
    pub fn read_ahead(&mut self, ahead: Option<Rc<Ahead>>) {
        self.ahead = ahead;
        self.tell_queued();
    }

    fn tell_queued(&self) {
        let queued = self.has_next_known();
        self.playback.iter().for_each(|p| p.set_queued(queued));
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
        if let Some(mut live) = self.live.take() {
            let leave = live.tick(self, video);
            self.live = Some(live);
            return leave;
        }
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
                    self.kept = kept;
                    if refused {
                        self.quality = None;
                    }
                    if file != self.sheet_file {
                        (self.sheet, self.sheet_file, self.pictures) = (None, file, Vec::new());
                        *sheet_wanted = Some(file);
                    }
                }
                Notice::Ended => ended = true,
                Notice::Reconnecting => self.reconnecting = true,
                Notice::Failed(PlaybackError::SignedOut) => return Some(Leave::SignIn),
                Notice::Failed(e) => match self.skips(&e) {
                    Some(next) => {
                        let row = self.row().map(|(_, row)| row);
                        self.gone.extend(row);
                        return Some(Leave::Missing(next));
                    }
                    None => self.failed(Trouble::Failed(e)),
                },
                Notice::Superseded => self.failed(Trouble::Superseded),
            }
        }
        if ended && self.party {
            video.halt();
            return Some(Leave::Party(None));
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
        let skips = !self.party;
        if skips && self.habits.skip_intro && reached.is_some() && cx.skip && !self.skipped_intro && !self.controls.skip_dismissed() {
            self.skipped_intro = true;
            if let Some(intro) = markers.intro {
                self.seek_exact(video, intro.end_seconds);
            }
        }
        let outro = markers.outro;
        if skips
            && self.habits.skip_credits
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
            if self.party {
                return Some(Leave::Party(Some(Wish::Seek(to))));
            }
            self.seek(video, to);
        }
        None
    }

    fn seek(&mut self, video: &mut dyn Player, to: f64) {
        video.seek(to);
        self.sought(to);
    }

    /// Where the party says to be.
    pub fn go_to(&mut self, video: &mut dyn Player, to: f64) {
        self.seek_exact(video, to);
    }

    fn seek_exact(&mut self, video: &mut dyn Player, to: f64) {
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
        if let Some(mut live) = self.live.take() {
            let leave = live.key(key, self, video);
            self.live = Some(live);
            return leave;
        }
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
            if loaded
                && !self.party
                && let Some(to) = unseen_jump(key, self.position.seconds, self.context().duration)
            {
                self.sought(to);
            }
            return (key == Key::Back).then_some(Leave::Close);
        }
        self.position = video.position();
        let rows = self.choices();
        let cx = Context { settings: self.has_settings(), ..self.context() };
        match self.controls.key(key, Instant::now(), cx, rows.len())? {
            Action::Close => return Some(Leave::Close),
            Action::Toggle if self.party => return Some(Leave::Party(Some(Wish::Toggle))),
            Action::Toggle => {
                self.set_paused(video, !self.position.paused);
            }
            Action::Seek(to) if self.party => return Some(Leave::Party(Some(Wish::Seek(to)))),
            Action::Seek(to) => self.seek(video, to),
            Action::SkipIntro => {
                if let Some(intro) = self.playback.as_ref()?.info().markers.intro {
                    if self.party {
                        return Some(Leave::Party(Some(Wish::Seek(intro.end_seconds))));
                    }
                    self.seek_exact(video, intro.end_seconds);
                }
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
                Some(More::Queue) => {
                    self.controls.menu = None;
                    return Some(Leave::Queue);
                }
                Some(More::Party) => {
                    self.controls.hide();
                    return Some(Leave::PartyPanel);
                }
                Some(More::Stats) => {
                    self.stats = if self.stats.is_some() { None } else { Some(Instant::now() - STATS) };
                }
                Some(item) => {
                    let menu = match item {
                        More::Quality => Menu::Quality,
                        More::Chapters => Menu::Chapters,
                        More::Versions => Menu::Versions,
                        More::Report => Menu::Report,
                        _ => Menu::Speed,
                    };
                    // A party is not paused for a report.
                    if menu == Menu::Report && !self.party {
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
                if self.party {
                    return Some(Leave::Party(Some(Wish::Seek(at))));
                }
                self.seek_exact(video, at);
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

    /// Whether the open list has a gear.
    fn has_settings(&self) -> bool {
        self.controls.menu.and_then(|(menu, _)| menu.settings()).is_some_and(|pane| !self.list(pane).is_empty())
    }

    /// The first subtitle setting, and the only one of a picture: there while the player draws the track itself.
    fn has_delay(&self) -> bool {
        let Some(info) = self.playback.as_ref().map(Playback::info) else { return false };
        let sub = info.subtitle_index.and_then(|i| info.subtitles.get(i));
        sub.is_some_and(|s| !s.needs_burn_in(info.direct_play))
    }

    fn is_delay(&self, menu: Menu, row: usize) -> bool {
        menu == Menu::SubtitleSettings && row == 0 && self.has_delay()
    }

    fn is_sound_delay(&self, menu: Menu, row: usize) -> bool {
        menu == Menu::AudioSettings && row == 0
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
        if let Some(seconds) = newly_kept(&mut self.delay, info, &picks) {
            video.set_subtitle_delay(seconds);
        }
    }

    /// What the More menu holds for this file.
    fn more(&self) -> Vec<More> {
        let Some(info) = self.playback.as_ref().map(Playback::info) else { return Vec::new() };
        let mut rows = vec![More::Quality];
        rows.extend((self.waiting() > 0).then_some(More::Queue));
        // The party sets the speed.
        rows.extend((!self.party).then_some(More::Speed));
        rows.push(More::Zoom);
        rows.extend((info.chapters.len() > 1).then_some(More::Chapters));
        rows.extend((info.versions.len() > 1).then_some(More::Versions));
        rows.extend(self.reportable.then_some(More::Report));
        rows.push(More::Stats);
        if self.party {
            rows.insert(0, More::Party);
        }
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
        if self.live.is_some() {
            match action {
                remote::Action::Play => video.set_paused(false),
                remote::Action::Pause => video.set_paused(true),
                remote::Action::Toggle => video.set_paused(!video.position().paused),
                _ => return Err("unsupported_action"),
            }
            return Ok(None);
        }
        self.heard(&action);
        if self.ended && action == remote::Action::Next {
            return self.next().map(|n| Some(Leave::Next(n))).ok_or("no_next");
        }
        if let remote::Action::Seek(to) = action
            && !video.has_picture()
            && !self.ended
            && !self.party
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
            remote::Action::Play if self.party => return Ok(Some(Leave::Party(Some(Wish::Play)))),
            remote::Action::Pause if self.party => return Ok(Some(Leave::Party(Some(Wish::Pause)))),
            remote::Action::Toggle if self.party => return Ok(Some(Leave::Party(Some(Wish::Toggle)))),
            remote::Action::Seek(to) if self.party => {
                return Ok(Some(Leave::Party(Some(Wish::Seek(within_title(to, self.context().duration))))));
            }
            remote::Action::Seek(to) => {
                self.seek(video, within_title(to, self.context().duration));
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
            | remote::Action::Text { .. }
            | remote::Action::Karaoke { .. } => return Err("no_player"),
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
                memory.change(&title, |p| p.subtitle = Some(value))
            }
            Menu::Quality => {
                (self.offer, self.stalls) = (None, Stalls::default());
                let rungs = playback.info().qualities.clone();
                return Some(self.pick_quality(row, &rungs));
            }
            // Handled where the key is.
            Menu::More | Menu::Speed | Menu::Chapters | Menu::Versions | Menu::Report | Menu::AudioSettings | Menu::SubtitleSettings => {
                return None;
            }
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
fn newly_kept(told: &mut i32, info: &Info, picks: &Picks) -> Option<f64> {
    let delay = track(info, info.subtitle_index).map_or(0, |t| picks.delay(&t));
    (delay != std::mem::replace(told, delay)).then(|| f64::from(delay) / 10.0)
}

/// The track a row of the subtitle list picks; `None` for one gone since.
fn picked(info: &Info, row: usize) -> Option<Option<usize>> {
    let index = row.checked_sub(1);
    index.is_none_or(|i| i < info.subtitles.len()).then_some(index)
}

/// A margin after a press; OK goes round.
fn stepped(margin: u32, max: u32, way: Option<i32>) -> u32 {
    match way {
        Some(way) => raised(margin, way, max),
        None if margin >= max => 0,
        None => raised(margin, 1, max),
    }
}

/// What a key on a setting under the delay asks of the app; `way` is Left or Right, `None` is OK.
fn comfort(info: &Info, style: SubtitleStyle, menu: Menu, row: usize, way: Option<i32>) -> Option<Leave> {
    let row = row.checked_sub(1)?;
    if menu == Menu::AudioSettings {
        return [Leave::Night, Leave::Voices].into_iter().nth(row).filter(|_| way.is_none());
    }
    if menu != Menu::SubtitleSettings || !info.plain_subtitle() {
        return None;
    }
    // OK has one way only, so it goes round.
    let step = |at: usize, len: usize| way.map_or_else(|| (at + 1) % len, |way| at.saturating_add_signed(way as isize).min(len - 1));
    let mut next = style;
    match row {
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
        match comfort(info, style, Menu::SubtitleSettings, 1 + row, way)? {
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
    fn the_look_of_a_text_subtitle_is_changed_from_its_settings() {
        let text = with(Subtitle { codec: "subrip".into(), ..Subtitle::default() });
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
        assert_eq!(pressed(&with(Subtitle { image: true, ..Subtitle::default() }), style, 0, None), None, "a picture has its own look");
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
        assert_eq!(newly_kept(&mut told, &episode(9), &picks), Some(0.7));
        assert_eq!(newly_kept(&mut told, &episode(9), &picks), None, "told once");
        assert_eq!(newly_kept(&mut told, &episode(11), &picks), Some(0.0));
        assert_eq!(newly_kept(&mut told, &Info::default(), &picks), None, "subtitles off");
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
        assert_eq!(picked(&info, 2), None, "not Off");
    }

    #[test]
    fn the_sound_switches_are_under_the_sound_delay() {
        let pressed = |row, way| comfort(&Info::default(), SubtitleStyle::default(), Menu::AudioSettings, row, way);
        assert!(matches!(pressed(1, None), Some(Leave::Night)));
        assert!(matches!(pressed(2, None), Some(Leave::Voices)));
        assert!(pressed(0, None).is_none(), "that one is the delay");
        assert!(pressed(1, Some(1)).is_none());
    }

    #[test]
    fn a_playlist_goes_on_to_its_next_item_and_stops_after_the_last() {
        let item = |media| Queued { target: Target { media, episode: None }, name: String::new(), episode: None, look: Default::default() };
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

        // Item 4 played from the queue, ahead of rows that turn out to have no file.
        let mut played = picked(4, true);
        played.picture_since = Some(Instant::now());
        played.aside = Some(Aside::Next(Some(item(2))));
        let missing = after(&played);
        assert_eq!(missing.skips(&PlaybackError::FileMissing), Some(item(3).target));
        assert_eq!(after(&missing).skips(&PlaybackError::FileMissing), Some(item(5).target), "not twice in a row");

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

    #[test]
    fn the_queue_goes_first_and_what_it_came_before_waits() {
        let item =
            |media, episode| Queued { target: Target { media, episode }, name: String::new(), episode: None, look: Default::default() };
        let film = |media| item(media, None);
        let ahead = |rows: &[(i64, Queued)]| Some(Rc::new(Ahead { list: 9, rows: rows.to_vec() }));
        let list = Rc::new(Queue { items: [1, 2, 3].map(film).to_vec(), autoplay: false });
        let after = |old: &mut Session| {
            let next = old.next().expect("something follows");
            old.pass(next);
            let mut session = Session::new(2, next);
            session.continues(old);
            session.ahead = old.ahead.clone();
            session
        };

        let mut first = Session::new(1, film(1).target);
        first.queue = Some(list);
        first.ahead = ahead(&[(40, film(8)), (41, item(7, Some(70)))]);
        assert!(first.follows(), "the queue chains whatever the list says");
        let mut queued = after(&mut first);
        assert_eq!((queued.target, first.left), (film(8).target, None), "the list's film stays where it was");
        assert_eq!(queued.skips(&PlaybackError::FileMissing), Some(item(7, Some(70)).target), "gone");
        let mut episode = after(&mut queued);
        assert_eq!(queued.left, Some((9, 40)), "moved on from: it leaves the queue");
        assert_eq!(episode.has_next_known(), Some(true));
        let mut resumed = after(&mut episode);
        assert_eq!(resumed.target, film(2).target, "the list goes on after the queue");
        assert_eq!(resumed.next(), Some(film(3).target));
        resumed.pass(resumed.target);
        assert_eq!(resumed.left, None, "a retry keeps the row");

        let mut alone = Session::new(3, film(5).target);
        assert_eq!(alone.has_next_known(), None, "left to the show's episodes");
        alone.ahead = ahead(&[(40, film(8)), (41, film(9))]);
        alone.gone = vec![40];
        assert_eq!(alone.next(), Some(film(9).target), "a row without a file is not offered again");
        assert_eq!(after(&mut alone).next(), None, "a film leaves nothing waiting");

        let mut over = Session::new(5, film(8).target);
        over.ahead = ahead(&[(40, film(8)), (41, film(9))]);
        over.put_by(film(3).target);
        let mut picked = Session::new(6, film(3).target);
        picked.continues(&over);
        picked.ahead = over.ahead.clone();
        assert_eq!((picked.next(), over.left), (Some(film(9).target), None), "picked over: kept, and not chained");

        let mut queued_film = Session::new(4, film(8).target);
        queued_film.aside = Some(Aside::Next(Some(item(7, Some(71)))));
        let episode = after(&mut queued_film);
        assert!(episode.target == item(7, Some(71)).target && episode.aside.is_none(), "the show goes on");
    }

    #[test]
    fn a_queued_episode_moves_the_show_forward_only() {
        let numbered = |episode, number| {
            let target = Target { media: 7, episode: Some(episode) };
            Queued { target, name: String::new(), episode: Some((1, number, None)), look: Default::default() }
        };
        let ahead = |queued: &Queued| Some(Rc::new(Ahead { list: 9, rows: vec![(40, queued.clone())] }));
        let after = |queued: &Queued| {
            let mut old = Session::new(1, numbered(50, 5).target);
            (old.aside, old.ahead) = (Some(Aside::Next(Some(numbered(60, 6)))), ahead(queued));
            let mut session = Session::new(2, queued.target);
            session.continues(&old);
            session.context_next().map(|q| q.target)
        };
        assert_eq!(after(&numbered(10, 1)), Some(numbered(60, 6).target), "an earlier one leaves the show where it was");
        assert_eq!(after(&numbered(80, 8)), None, "further on: the show follows what it loads");

        let mut playlist = Session::new(1, numbered(50, 5).target);
        playlist.queue = Some(Rc::new(Queue { items: vec![numbered(50, 5), numbered(60, 6), numbered(80, 8)], autoplay: true }));
        playlist.ahead = ahead(&numbered(80, 8));
        let mut queued = Session::new(2, numbered(80, 8).target);
        queued.continues(&playlist);
        assert_eq!(queued.context_next().map(|q| q.target), Some(numbered(60, 6).target), "a playlist row leaves the list in place");

        let mut loading = Session::new(1, numbered(50, 5).target);
        let film = Queued { target: Target { media: 8, episode: None }, name: String::new(), episode: None, look: Default::default() };
        loading.ahead = ahead(&film);
        let mut queued = Session::new(2, film.target);
        queued.continues(&loading);
        assert_eq!(queued.unresolved(), Some(numbered(50, 5).target), "the show is kept while its next one is unknown");
        let next = NextEpisode { episode_id: 60, season_number: 1, episode_number: 6, title: None, still_url: None };
        queued.resolve(Some(("Show".into(), Some(next))));
        assert_eq!(queued.next(), Some(numbered(60, 6).target));
    }
}
