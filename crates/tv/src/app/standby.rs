//! Standby, the screen saver, and what goes to and comes from the TV.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use fliks_core::api::{Client, VIDEOS};
use fliks_core::focus::Key;
use fliks_core::models::{Kind as Title, List, Media};
use fliks_core::music::queue::random;
use fliks_core::playback::{Player, Position};
use fliks_system::audio::Kind;
use fliks_system::cec::Event;
use fliks_system::input::Action;
use fliks_system::remotes::DeviceId;
use fliks_system::updates::State;
use serde::{Deserialize, Deserializer, Serialize};
use slint::{ComponentHandle, Image, Timer, TimerMode};

use super::{APP, App, with};
use crate::images::{Fit, Spec};
use crate::{Failure, Message, Screen, StandbyData};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Power {
    /// Minutes before the screen saver; 0 for never.
    pub saver: u32,
    /// Nothing behind the clock of the saver, in place of a picture.
    pub saver_black: bool,
    pub saver_clock: bool,
    /// Minutes without a button or a playback before the box sleeps; 0 for never.
    pub sleep_idle: u32,
    pub pause_with_tv: bool,
    pub wake_tv: bool,
    pub home_takes_tv: bool,
    /// So does the Home button of a Fire TV's own remote.
    pub tv_home: bool,
    #[serde(alias = "tv_volume", deserialize_with = "volume_buttons")]
    pub volume_buttons: VolumeButtons,
}

/// What the box does with the volume buttons while the sound is on the TV.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VolumeButtons {
    #[default]
    Tv,
    Box,
    /// The remote drives the TV by itself: passed on, each press would count twice.
    Nothing,
}

/// It was once a switch: on for the TV, off for the box.
fn volume_buttons<'de, D: Deserializer<'de>>(from: D) -> Result<VolumeButtons, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Kept {
        Switch(bool),
        Choice(VolumeButtons),
    }
    Ok(match Kept::deserialize(from)? {
        Kept::Switch(true) => VolumeButtons::Tv,
        Kept::Switch(false) => VolumeButtons::Box,
        Kept::Choice(choice) => choice,
    })
}

impl Default for Power {
    fn default() -> Self {
        Self {
            saver: 5,
            saver_black: false,
            saver_clock: true,
            sleep_idle: 120,
            pause_with_tv: true,
            wake_tv: true,
            home_takes_tv: true,
            tv_home: true,
            volume_buttons: VolumeButtons::Tv,
        }
    }
}

/// The saver shows the next film this often.
const PICTURE: Duration = Duration::from_secs(60);
/// Its clock takes this long to fade; `StandbyCover` has the same.
const FADE: Duration = Duration::from_millis(500);
/// How long a picture on its way is waited for.
const PATIENCE: Duration = Duration::from_secs(10);
const UNSEEN: &str = "/api/media/recently-added?mode=file&limit=50&excludeWatched=true";
pub(crate) const SLEEP: u16 = 142;

pub struct Standby {
    pub(super) asleep: bool,
    /// Asleep because the TV went off: the TV coming back ends it.
    by_tv: bool,
    saver: bool,
    /// Since when the box says it is about to sleep: any button calls it off.
    warned: Option<Instant>,
    /// The last button, command or second of playback.
    busy: Instant,
    /// The last second of a film or of music.
    played: Instant,
    /// What the idle file says.
    told: Instant,
    idle_file: PathBuf,
    /// The button that woke the box does nothing else.
    waking: Option<(DeviceId, u16)>,
    /// The TV does not take the volume buttons.
    refused: bool,
    /// Where the clock is, from 0 to 1 across and down the room it has.
    place: (f32, f32),
    /// Films not seen, which the saver goes through; `None` until the server answers.
    films: Option<Vec<Media>>,
    /// The next one to show.
    turn: usize,
    /// The saver is on screen: it waits for its first picture.
    lit: bool,
    /// Since when it waits, or shows this film.
    turned: Instant,
    /// The clock has gone elsewhere under this film, and since when it fades out to do so.
    moved: bool,
    clock_out: Option<Instant>,
    /// A film's picture is on screen.
    pictured: bool,
    _timer: Timer,
}

impl Standby {
    /// `heard`: what the TV says.
    pub fn start(heard: Receiver<Event>) -> Self {
        std::thread::spawn(move || {
            for event in heard {
                let _ = slint::invoke_from_event_loop(move || with(|a| a.tv(event)));
            }
        });
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, Duration::from_secs(1), || tick(Instant::now()));
        let now = Instant::now();
        let run = std::env::var_os("RUNTIME_DIRECTORY").map_or_else(|| "/run/fliks".into(), PathBuf::from);
        let idle_file = run.join("idle");
        // Kept from before: an app that crashes in a loop must still look idle.
        let _ = OpenOptions::new().write(true).create_new(true).open(&idle_file);
        let (asleep, by_tv, saver, warned, waking, refused, place) = (false, false, false, None, None, false, (chance(), chance()));
        let (lit, moved, clock_out) = (false, false, None);
        let (played, busy, told, turned) = (now, now, now, now);
        let (films, turn, pictured) = (None, 0, false);
        Self {
            asleep,
            by_tv,
            saver,
            warned,
            played,
            busy,
            told,
            idle_file,
            waking,
            refused,
            place,
            films,
            turn,
            lit,
            turned,
            moved,
            clock_out,
            pictured,
            _timer: timer,
        }
    }
}

/// Draws only when something changes, unlike `with`.
fn tick(now: Instant) {
    APP.with_borrow_mut(|app| {
        if let Some(app) = app {
            if app.idle(now) {
                app.update();
            } else {
                app.say_screen();
            }
        }
    });
}

/// The update fetcher reads this file: absent while something plays, its time the last use.
fn say_idle(file: &Path, plays: bool) {
    if plays {
        let _ = std::fs::remove_file(file);
        return;
    }
    let opened = OpenOptions::new().write(true).create(true).truncate(false).open(file);
    let _ = opened.and_then(|f| f.set_modified(SystemTime::now()));
}

/// No output found yet counts as the TV.
fn is_tv(output: Option<Kind>) -> bool {
    output.is_none_or(|kind| kind == Kind::Tv)
}

/// Music paused, or handed over paused, is not playing.
fn heard(music: Option<Position>) -> bool {
    music.is_some_and(|p| !p.paused)
}

/// Whether the box is in use (no idle file) and whether the saver is kept away: music shows under it.
pub(crate) fn running(film: bool, music: bool) -> (bool, bool) {
    (film || music, film)
}

/// A TV may say nothing when it comes back, and the first setup may have no remote to wake the box.
fn setting_up(server: bool, top: Option<Screen>) -> bool {
    !server || matches!(top, Some(Screen::Welcome | Screen::Phone))
}

/// Since the last button, or since what played stopped.
fn quiet(now: Instant, busy: Instant, played: Instant) -> Duration {
    now.saturating_duration_since(busy.max(played))
}

/// A film left paused does not keep the box up.
pub(crate) fn sleep_due(minutes: u32, plays: bool, idle: Duration) -> bool {
    minutes > 0 && !plays && idle >= Duration::from_secs(u64::from(minutes) * 60)
}

/// The notice before the box sleeps when idle.
const WARN: Duration = Duration::from_secs(30);

/// Since when the notice is up, and whether the box sleeps now; `due` says the idle delay is that close.
fn warning(since: Option<Instant>, due: bool, now: Instant) -> (Option<Instant>, bool) {
    match since.filter(|_| due) {
        None => (due.then_some(now), false),
        Some(since) if now.saturating_duration_since(since) >= WARN => (None, true),
        since => (since, false),
    }
}

/// Power or Sleep under the notice or the saver sends the box to sleep instead of waking it.
fn asks_sleep(asleep: bool, key: Option<Key>, code: u16) -> bool {
    !asleep && (key == Some(Key::Power) || code == SLEEP)
}

/// Home also brings back a TV that shows something else. A sleeping box takes it by waking.
fn takes_tv(on: bool, asleep: bool, key: Option<Key>, action: Action) -> bool {
    on && !asleep && key == Some(Key::Home) && action == Action::Press
}

/// "Sleep", which a TV also sends as "power off", and a headset left connected.
fn never_wakes(headset: bool, code: u16) -> bool {
    headset || code == SLEEP
}

/// An asleep box sends no order: the TV may show something else by now.
fn turns_tv_off(was_asleep: bool, wake_tv: bool) -> bool {
    wake_tv && !was_asleep
}

/// The films of `list` the saver can show.
fn showable(list: Vec<Media>) -> Vec<Media> {
    list.into_iter().filter(|m| m.kind == Title::Movie && !m.watched && m.fanart_url.is_some()).collect()
}

/// None without a server: the saver then shows the page it covers.
fn unseen(client: &Client) -> Vec<Media> {
    showable(client.get_of::<List<Media>>(VIDEOS, UNSEEN).map(|list| list.0).unwrap_or_default())
}

/// From 0 to 1.
fn chance() -> f32 {
    random(1000) as f32 / 1000.0
}

/// A quarter of the room away at least, both ways: the clock never lights the same place twice in a row.
fn elsewhere((across, down): (f32, f32), a: f32, b: f32) -> (f32, f32) {
    let jump = |from: f32, by: f32| (from + 0.25 + by / 2.0).fract();
    (jump(across, a), jump(down, b))
}

/// A film left paused is covered too.
fn saver_due(minutes: u32, film: bool, idle: Duration) -> bool {
    minutes > 0 && !film && idle >= Duration::from_secs(u64::from(minutes) * 60)
}

impl App {
    /// True when something changed on screen.
    fn idle(&mut self, now: Instant) -> bool {
        self.watch_battery(now);
        self.watch_current(now);
        self.watch_card(now);
        self.watch_offer(now);
        self.follow_tv_home();
        // A film left paused, or stopped on an error, does not keep the box busy.
        let film = self.playing.as_ref().is_some_and(|s| s.runs()) && !self.standby.asleep && !self.video.position().paused;
        let music = heard(self.cx.music.as_ref().map(|m| m.music.position()));
        let (plays, film) = running(film, music);
        // An update would take the TV back from its app.
        let plays = plays || self.on_tv_app();
        // Words being sung are being read.
        let covers = self.may_cover() && !(music && self.on_stage());
        let standby = &mut self.standby;
        if film {
            standby.busy = now;
        }
        if plays {
            standby.played = now;
        }
        if plays != self.cx.plays || standby.busy > standby.told {
            (self.cx.plays, standby.told) = (plays, standby.busy);
            say_idle(&standby.idle_file, plays);
        }
        let soon = quiet(now, self.standby.busy, self.standby.played) + WARN;
        let due = !self.standby.asleep && sleep_due(self.cx.prefs.settings.power.sleep_idle, plays, soon) && !self.stays_up();
        let warned = self.standby.warned;
        let (next, sleeps) = warning(warned, due, now);
        self.standby.warned = next;
        if sleeps {
            // The TV is told nothing: it may show something else without having said so.
            self.sleep();
            return true;
        }
        if next.is_some() != warned.is_some() {
            return true;
        }
        let standby = &mut self.standby;
        if standby.asleep {
            return false;
        }
        if standby.saver {
            // A film that resumes by itself is not left under the saver.
            if film {
                standby.saver = false;
                return true;
            }
            return self.turn_saver(now);
        }
        let idle = now.saturating_duration_since(standby.busy);
        standby.saver = covers && saver_due(self.cx.prefs.settings.power.saver, film, idle);
        let started = standby.saver;
        if started {
            self.start_saver(now);
        }
        started
    }

    pub(super) fn start_saver(&mut self, now: Instant) {
        let standby = &mut self.standby;
        (standby.saver, standby.lit, standby.turned, standby.clock_out) = (true, false, now, None);
        self.ask_films();
    }

    /// The next film, and the clock elsewhere half-way between two of them. True when something changed.
    fn turn_saver(&mut self, now: Instant) -> bool {
        let since = now.saturating_duration_since(self.standby.turned);
        if self.standby.lit {
            if let Some(out) = self.standby.clock_out {
                if now.saturating_duration_since(out) < FADE {
                    return false;
                }
                (self.standby.clock_out, self.standby.place) = (None, elsewhere(self.standby.place, chance(), chance()));
                return true;
            }
            if !self.standby.moved && since >= PICTURE / 2 {
                (self.standby.clock_out, self.standby.moved) = (Some(now), true);
                // Asked for now, to be there at its turn.
                self.saver_art();
                return true;
            }
            if since < PICTURE {
                return false;
            }
        }
        // The page, or the last film, stays until there is something to show.
        let due = if self.standby.lit { since - PICTURE } else { since };
        let art = self.saver_art();
        let coming = self.standby.films.as_ref().is_none_or(|films| !films.is_empty());
        if art.is_none() && coming && due < PATIENCE {
            return false;
        }
        self.show_art(art);
        let standby = &mut self.standby;
        (standby.lit, standby.turned, standby.moved, standby.turn) = (true, now, false, standby.turn + 1);
        true
    }

    /// The film whose turn it is, once its picture is there.
    fn saver_art(&mut self) -> Option<(Image, Media)> {
        let films = self.standby.films.as_ref()?;
        let film = films.get(self.standby.turn % films.len().max(1))?.clone();
        let (width, height) = self.cx.size();
        let spec = Spec::new(film.fanart_url.as_deref()?, 1280, (1280.0 * height / width).round() as u32, Fit::Cover(0));
        Some((self.cx.images.get(spec)?, film))
    }

    fn show_art(&mut self, art: Option<(Image, Media)>) {
        let Some(window) = self.cx.window.upgrade() else { return };
        let data = window.global::<StandbyData>();
        if let Some((image, film)) = art {
            data.set_art(image);
            data.set_title(film.title.as_str().into());
            self.standby.pictured = true;
        } else if !self.standby.pictured {
            // No film, or its picture did not come: the page's own.
            let page = self.backdrop.spec.clone().filter(|_| !self.cx.prefs.settings.power.saver_black);
            data.set_title(Default::default());
            data.set_art(page.and_then(|spec| self.cx.images.get(spec)).unwrap_or_default());
        }
    }

    /// Not on a board that decodes as little as it can, nor over a film left paused: its own stays.
    fn ask_films(&mut self) {
        (self.standby.films, self.standby.pictured) = (None, false);
        if self.cx.prefs.settings.power.saver_black || self.cx.sys.abilities().calm || self.playing.is_some() {
            self.standby.films = Some(Vec::new());
            return;
        }
        let client = self.cx.client.clone();
        std::thread::spawn(move || {
            let films = unseen(&client);
            let _ = slint::invoke_from_event_loop(move || {
                with(|a| {
                    a.standby.films = Some(films);
                });
            });
        });
    }

    /// Used in the last ten minutes, or something plays or is paused: a phone offers its remote then.
    pub(super) fn in_use(&self) -> bool {
        let quiet = quiet(Instant::now(), self.standby.busy, self.standby.played);
        !self.asleep() && (self.cx.plays || self.playing.is_some() || quiet < Duration::from_secs(10 * 60))
    }

    /// Nothing shown now would be seen.
    pub(super) fn covered(&self) -> bool {
        self.standby.asleep || self.standby.saver
    }

    /// The saver never covers the setup, a sign-in code or a failure: without a paired remote,
    /// nothing would bring the picture back.
    fn may_cover(&mut self) -> bool {
        !self.on_tv_app()
            && self.signed_in()
            && self.nav.top_mut().is_some_and(|e| e.failure == Failure::None && e.page.screen() != Screen::Welcome)
    }

    /// The first setup, or an update on its way: the box does not go to sleep by itself.
    fn stays_up(&mut self) -> bool {
        let top = self.nav.top_mut().map(|e| e.page.screen());
        setting_up(self.cx.client.server().is_some(), top)
            || matches!(self.cx.sys.updates().read().state, State::Downloading(_) | State::Installing)
    }

    /// At start: the TV may be on another input. True when the box was just powered on.
    pub(super) fn take_input(&mut self) -> bool {
        // Asked once: it remembers that this start was seen.
        let powered = self.cx.sys.powered_on();
        if powered && self.cx.prefs.settings.power.wake_tv {
            self.cx.cec.claim();
        }
        powered
    }

    /// The dev script's: as if two hours had gone by, short of the sleep when idle.
    #[cfg(feature = "dev")]
    pub fn pretend_idle(&mut self) {
        self.idle(self.standby.busy.max(self.standby.played) + Duration::from_secs(7_199));
        self.standby.turned = Instant::now();
    }

    /// Screen off and nothing plays on; what was there stays.
    pub fn sleep(&mut self) {
        // Asleep, this box watches nothing with anyone.
        self.party_leave(true);
        // Before the returns below: music started while asleep stops too.
        self.pause_music();
        self.screen_off();
    }

    fn screen_off(&mut self) {
        self.drop_tv_app();
        self.standby.warned = None;
        // A Play still waiting would start in the dark, also with music left on another output.
        self.cx.sought.forget();
        if self.standby.asleep {
            return;
        }
        (self.standby.asleep, self.standby.saver, self.standby.by_tv) = (true, false, false);
        self.cx.cec.set_asleep(true);
        self.switch_output(false);
        self.dismiss();
        self.hold_film();
    }

    /// Held even while it loads, and no next episode by itself.
    pub(super) fn hold_film(&mut self) {
        // A channel held would keep the server's tuner for nothing.
        if self.watches_live() {
            return self.close_player();
        }
        if let Some(session) = self.playing.as_mut() {
            session.hold(&mut self.video);
            self.player_tick();
        }
    }

    /// Someone asked for it: a TV that shows the box goes off with it.
    pub(crate) fn sleep_by_choice(&mut self) {
        let was_asleep = self.standby.asleep;
        self.sleep();
        if turns_tv_off(was_asleep, self.cx.prefs.settings.power.wake_tv) {
            self.cx.cec.off();
        }
    }

    /// The box's picture, off while it sleeps.
    fn switch_output(&self, on: bool) {
        if let Some(screen) = &self.cx.screen {
            screen.set_off(!on);
        }
    }

    pub(super) fn pause_music(&mut self) {
        // Songs still being looked up would start in the dark, or on the TV's speakers.
        self.cx.sought.forget();
        let Some(playing) = &mut self.cx.music else { return };
        playing.music.set_paused(&mut self.video, true);
        self.music_tick();
    }

    pub(crate) fn asleep(&self) -> bool {
        self.standby.asleep
    }

    /// Counts as use of the box.
    pub(super) fn used(&mut self) {
        self.standby.busy = Instant::now();
    }

    /// A button or a command: ends standby, the screen saver or the sleep notice, false when there was none.
    pub fn wake(&mut self) -> bool {
        self.used();
        let standby = &mut self.standby;
        let warned = standby.warned.take().is_some();
        if !standby.asleep && !standby.saver && !warned {
            return false;
        }
        standby.saver = false;
        if standby.asleep {
            self.leave_standby();
            if self.cx.prefs.settings.power.wake_tv {
                self.cx.cec.wake();
            }
        }
        true
    }

    /// `wake` by a key, which does nothing else.
    pub(super) fn wake_on(&mut self, key: Option<Key>) -> bool {
        // The second OK of a double press would press what was under the saver, its notice or the dark screen.
        if key == Some(Key::Ok) && (self.standby.saver || self.standby.warned.is_some() || self.standby.asleep) {
            let screen = self.ok_screen(true);
            self.last_ok.doubles(Key::Ok, screen, Instant::now());
        }
        self.wake()
    }

    /// The one way out of standby, whoever ends it.
    fn leave_standby(&mut self) {
        (self.standby.asleep, self.standby.refused) = (false, false);
        self.cx.cec.set_asleep(false);
        self.switch_output(true);
        self.ask_again(super::RETRY);
        // The page slept with the box: read again if it is old.
        if self.playing.is_none() {
            self.returned();
        }
    }

    /// Before `stirs`, which spends the button on the saver: it is often there by the time a cast ends.
    pub(super) fn take_tv(&self, key: Option<Key>, action: Action) {
        if takes_tv(self.cx.prefs.settings.power.home_takes_tv, self.standby.asleep, key, action) {
            self.cx.cec.take();
        }
    }

    /// Takes the buttons that only wake the box.
    pub(super) fn stirs(&mut self, device: DeviceId, code: u16, key: Option<Key>, action: Action, headset: bool) -> bool {
        if self.standby.asleep && never_wakes(headset, code) {
            // Music goes on under a sleeping box: its headset still pauses it.
            if headset
                && action == Action::Press
                && let Some(key) = key
            {
                self.headset_asleep(key);
            }
            return true;
        }
        // A headset's button is not spent on the saver or the notice: it also acts.
        if headset {
            self.wake();
            return false;
        }
        if self.standby.waking == Some((device, code)) {
            // Held or let go: still the press that woke the box.
            if action != Action::Press {
                if action == Action::Release {
                    self.standby.waking = None;
                }
                return true;
            }
            self.standby.waking = None;
        }
        if !self.standby.asleep && !self.standby.saver && self.standby.warned.is_none() {
            return false;
        }
        if action == Action::Press {
            if asks_sleep(self.standby.asleep, key, code) {
                self.used();
                self.sleep_by_choice();
            } else {
                self.wake_on(key);
            }
            self.standby.waking = Some((device, code));
        }
        true
    }

    pub fn tv(&mut self, event: Event) {
        match event {
            Event::Standby => {
                self.drop_tv_app();
                if self.cx.prefs.settings.power.pause_with_tv {
                    self.pause_tv_music();
                    let top = self.nav.top_mut().map(|e| e.page.screen());
                    if !setting_up(self.cx.client.server().is_some(), top) {
                        self.screen_off();
                    }
                }
                // Even after "Sleep now": the TV coming back then wakes the box.
                self.standby.by_tv = self.standby.asleep;
            }
            Event::Selected => {
                self.tv_shows_box();
                self.wake();
            }
            Event::Left => {
                if self.cx.prefs.settings.power.pause_with_tv && !self.standby.asleep {
                    self.pause_tv_music();
                    self.hold_film();
                }
            }
            // Ends the standby the TV began, and leaves the input alone.
            Event::Asked if self.standby.asleep && self.standby.by_tv => {
                self.leave_standby();
                self.cx.cec.answer();
                self.used();
            }
            Event::Asked => {}
            Event::Language(language) => self.cx.prefs.tv_speaks(language),
            Event::Taken(key) => {
                self.keep_tv_takes_volume(true);
                self.show_volume_sent(key);
            }
            Event::Refused(key) => {
                self.keep_tv_takes_volume(false);
                self.standby.refused = true;
                if self.on_tv_app() {
                    self.press_on_tv(key);
                } else {
                    self.box_volume_key(key);
                }
            }
        }
    }

    /// The TV went off or away: music on a headset or a USB card goes on.
    pub(super) fn pause_tv_music(&mut self) {
        if self.heard_on_tv() {
            self.pause_music();
        }
    }

    pub(super) fn heard_on_tv(&self) -> bool {
        is_tv(self.cx.sound.current().map(|o| o.kind))
    }

    pub(super) fn volume_buttons(&self) -> VolumeButtons {
        self.cx.prefs.settings.power.volume_buttons
    }

    /// Sends a volume button to the TV; false when the box has to act on it.
    pub(super) fn tv_volume(&mut self, key: Key) -> bool {
        // A headset or a USB card has its own level.
        if !self.heard_on_tv() {
            return false;
        }
        match self.volume_buttons() {
            VolumeButtons::Nothing => true,
            VolumeButtons::Tv if !self.standby.refused => {
                self.cx.cec.volume(key);
                true
            }
            _ => false,
        }
    }

    pub(super) fn restart(&mut self) {
        let sys = self.cx.sys.clone();
        std::thread::spawn(move || {
            if !sys.restart() {
                let _ = slint::invoke_from_event_loop(|| with(|a| a.show_toast(Message::Failed)));
            }
        });
    }

    pub(super) fn render_standby(&mut self) {
        // The first picture shows as it arrives, not at the next tick.
        if self.standby.saver && !self.standby.lit {
            self.turn_saver(Instant::now());
        }
        let Some(window) = self.cx.window.upgrade() else { return };
        let data = window.global::<StandbyData>();
        data.set_asleep(self.standby.asleep);
        data.set_saver(self.standby.saver && self.standby.lit);
        data.set_across(self.standby.place.0);
        data.set_down(self.standby.place.1);
        data.set_clock(self.cx.prefs.settings.power.saver_clock);
        data.set_clock_out(self.standby.clock_out.is_some());
        data.set_warning(self.standby.warned.is_some());
        if self.standby.asleep || self.standby.saver || self.standby.warned.is_some() {
            // The cover is drawn by the UI, which the box stops drawing over a video.
            self.video.overlay(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_and_sleep_do_not_call_the_sleep_off() {
        assert!(asks_sleep(false, Some(Key::Power), 116) && asks_sleep(false, None, SLEEP));
        assert!(!asks_sleep(false, Some(Key::Ok), 28));
        assert!(!asks_sleep(true, Some(Key::Power), 116), "asleep, Power wakes");
    }

    #[test]
    fn an_idle_box_says_so_thirty_seconds_before_it_sleeps() {
        let now = Instant::now();
        let after = |s| now + Duration::from_secs(s);
        assert_eq!(warning(None, true, now), (Some(now), false), "however long it had idled");
        assert_eq!(warning(Some(now), true, after(29)), (Some(now), false));
        assert_eq!(warning(Some(now), true, after(30)), (None, true));
        assert_eq!(warning(Some(now), false, after(10)), (None, false), "a button, or something plays");
    }

    #[test]
    fn the_saver_waits_and_never_covers_a_film() {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        assert!(!saver_due(5, false, minutes(4)));
        assert!(saver_due(5, false, minutes(5)));
        assert!(!saver_due(5, true, minutes(60)), "never over a film that plays");
        assert!(!saver_due(0, false, minutes(60)));
    }

    #[test]
    fn the_clock_goes_anywhere_but_where_it_was() {
        for step in 0..=100 {
            let (from, by) = (step as f32 / 101.0, step as f32 / 100.0);
            let (across, down) = elsewhere((from, 0.9), by, 1.0 - by);
            assert!((0.0..1.0).contains(&across) && (0.0..1.0).contains(&down));
            assert!((across - from).abs() > 0.24 && (down - 0.9).abs() > 0.24);
        }
    }

    #[test]
    fn home_takes_the_tv_back_unless_asleep_or_turned_off() {
        let home = Some(Key::Home);
        assert!(Power::default().home_takes_tv);
        assert!(takes_tv(true, false, home, Action::Press));
        assert!(!takes_tv(false, false, home, Action::Press), "turned off");
        assert!(!takes_tv(true, true, home, Action::Press), "waking has its own setting");
        assert!(!takes_tv(true, false, home, Action::Repeat) && !takes_tv(true, false, Some(Key::Ok), Action::Press));
    }

    #[test]
    fn a_tv_going_off_leaves_the_setup_lit() {
        assert!(setting_up(false, Some(Screen::Home)), "no server yet");
        assert!(setting_up(true, Some(Screen::Welcome)) && setting_up(true, Some(Screen::Phone)));
        assert!(!setting_up(true, Some(Screen::Home)) && !setting_up(true, Some(Screen::Who)));
    }

    #[test]
    fn a_box_already_asleep_leaves_the_tv_alone() {
        assert!(turns_tv_off(false, true));
        assert!(!turns_tv_off(true, true) && !turns_tv_off(false, false));
    }

    #[test]
    fn a_box_left_alone_sleeps_and_never_under_a_playback() {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        assert_eq!(Power::default().sleep_idle, 120);
        assert!(!sleep_due(120, false, minutes(119)) && sleep_due(120, false, minutes(120)));
        assert!(!sleep_due(120, true, minutes(600)), "a film or music");
        assert!(!sleep_due(0, false, minutes(600)), "never");
        let chosen: Power = serde_json::from_str(r#"{"sleep_idle":0}"#).unwrap();
        assert_eq!(chosen.sleep_idle, 0);
    }

    #[test]
    fn the_idle_time_starts_again_when_music_stops() {
        let now = Instant::now();
        let later = now + Duration::from_secs(10_000);
        assert_eq!(quiet(later, now, later - Duration::from_secs(5)), Duration::from_secs(5));
        assert_eq!(quiet(later, later, now), Duration::ZERO);
    }

    #[test]
    fn music_leaves_no_idle_file() {
        let file = std::env::temp_dir().join(format!("fliks-idle-music-{}", std::process::id()));
        say_idle(&file, running(false, false).0);
        assert!(file.exists());
        say_idle(&file, running(false, true).0);
        assert!(!file.exists());
    }

    #[test]
    fn music_handed_over_paused_counts_as_nothing_playing() {
        let paused = Position { paused: true, ..Position::default() };
        assert!(!heard(Some(paused)) && !heard(None) && heard(Some(Position::default())));
        assert_eq!(running(false, heard(Some(paused))), (false, false));
    }

    #[test]
    fn a_tv_going_off_leaves_music_on_another_output() {
        assert!(is_tv(None) && is_tv(Some(Kind::Tv)));
        assert!(!is_tv(Some(Kind::Headset)) && !is_tv(Some(Kind::Usb)));
    }

    #[test]
    fn the_saver_shows_only_films_not_seen_that_have_a_picture() {
        let film = |id, kind, watched, picture: bool| {
            let fanart_url = picture.then(|| "/p".to_string());
            Media { id, kind, watched, fanart_url, ..Media::default() }
        };
        let list = vec![
            film(1, Title::Movie, false, true),
            film(2, Title::Series, false, true),
            film(3, Title::Movie, true, true),
            film(4, Title::Movie, false, false),
        ];
        assert_eq!(showable(list).iter().map(|m| m.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn the_saver_shows_over_music_and_not_over_a_film() {
        let idle = Duration::from_secs(300);
        assert!(saver_due(5, running(false, true).1, idle));
        assert!(!saver_due(5, running(true, false).1, idle));
    }

    #[test]
    fn the_idle_file_is_gone_while_something_plays() {
        let file = std::env::temp_dir().join(format!("fliks-idle-{}", std::process::id()));
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
        say_idle(&file, false);
        OpenOptions::new().write(true).open(&file).unwrap().set_modified(old).unwrap();
        // What `start` does.
        let _ = OpenOptions::new().write(true).create_new(true).open(&file);
        assert_eq!(file.metadata().unwrap().modified().unwrap(), old);
        say_idle(&file, false);
        assert!(file.metadata().unwrap().modified().unwrap() > old);
        say_idle(&file, true);
        assert!(!file.exists());
        say_idle(&file, false);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn the_old_switch_of_the_volume_buttons_is_still_read() {
        let kept = |json| serde_json::from_str::<Power>(json).unwrap().volume_buttons;
        assert_eq!(kept("{}"), VolumeButtons::Tv);
        assert_eq!(kept(r#"{"tv_volume":true}"#), VolumeButtons::Tv);
        assert_eq!(kept(r#"{"tv_volume":false}"#), VolumeButtons::Box);
        let saved = serde_json::to_string(&Power { volume_buttons: VolumeButtons::Nothing, ..Power::default() }).unwrap();
        assert_eq!(kept(&saved), VolumeButtons::Nothing);
    }

    #[test]
    fn a_headset_and_sleep_wake_nothing() {
        assert!(never_wakes(true, 201), "pause on a headset");
        assert!(never_wakes(false, SLEEP));
        assert!(!never_wakes(false, 103));
    }
}
