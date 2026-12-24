//! Standby, the screen saver, the sleep timer, and what goes to and comes from the TV.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use fliks_core::focus::Key;
use fliks_core::playback::{Player, Position};
use fliks_system::audio::Kind;
use fliks_system::cec::{self, Cec, Event};
use fliks_system::input::Action;
use fliks_system::remotes::DeviceId;
use fliks_system::updates::State;
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Timer, TimerMode};

use super::{APP, App, with};
use crate::pages::Sleep;
use crate::system::System;
use crate::{Screen, StandbyData};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Power {
    /// Minutes before the screen saver; 0 for never.
    pub saver: u32,
    /// Minutes without a button or a playback before the box sleeps; 0 for never.
    pub sleep_idle: u32,
    pub pause_with_tv: bool,
    pub wake_tv: bool,
    pub tv_volume: bool,
}

impl Default for Power {
    fn default() -> Self {
        Self { saver: 5, sleep_idle: 120, pause_with_tv: true, wake_tv: true, tv_volume: true }
    }
}

/// The saver's art and clock go elsewhere this often.
const MOVE: Duration = Duration::from_secs(30);
const SLEEP: u16 = 142;
/// The sleep timer says it is about to act this long before.
const WARN: Duration = Duration::from_secs(30);

pub struct Standby {
    cec: Cec,
    pub(super) asleep: bool,
    /// Asleep because the TV went off: the TV coming back ends it.
    by_tv: bool,
    saver: bool,
    /// The sleep timer runs out: any button calls it off.
    warned: bool,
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
    place: i32,
    moved: Instant,
    _timer: Timer,
}

impl Standby {
    pub fn start(sys: &dyn System) -> Self {
        let (cec, heard) = cec::start(sys.cec());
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
        let (asleep, by_tv, saver, warned, waking, refused, place) = (false, false, false, false, None, false, 0);
        let (played, busy, told, moved) = (now, now, now, now);
        Self { cec, asleep, by_tv, saver, warned, played, busy, told, idle_file, waking, refused, place, moved, _timer: timer }
    }
}

/// Draws only when something changes, unlike `with`.
fn tick(now: Instant) {
    APP.with_borrow_mut(|app| {
        if let Some(app) = app
            && app.idle(now)
        {
            app.update();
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
fn running(film: bool, music: bool) -> (bool, bool) {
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
fn sleep_due(minutes: u32, plays: bool, idle: Duration) -> bool {
    minutes > 0 && !plays && idle >= Duration::from_secs(u64::from(minutes) * 60)
}

/// What the timer has left; the end of a film only nears while it plays.
fn left_of(sleep: Option<Sleep>, now: Instant, plays: bool, film: Option<Duration>) -> Option<Duration> {
    match sleep? {
        Sleep::At(_, end) => Some(end.saturating_duration_since(now)),
        Sleep::End => film.filter(|_| plays),
    }
}

fn warns(left: Option<Duration>) -> bool {
    left.is_some_and(|left| left <= WARN)
}

/// An asleep box sends no order: the TV may show something else by now.
fn turns_tv_off(was_asleep: bool, wake_tv: bool) -> bool {
    wake_tv && !was_asleep
}

/// What a button does to a timer that warns: nothing, or calls it off and says if that is all it does.
fn calls_off(warned: bool, key: Option<Key>) -> Option<bool> {
    warned.then_some(!matches!(key, Some(Key::Power | Key::VolumeUp | Key::VolumeDown | Key::Mute)))
}

/// "End of film" goes with the film it was set on; the minutes belong to the box.
pub(crate) fn kept_after_leaving(sleep: Option<Sleep>) -> Option<Sleep> {
    sleep.filter(|&s| s != Sleep::End)
}

/// A film left paused is covered too.
fn saver_due(minutes: u32, film: bool, idle: Duration) -> bool {
    minutes > 0 && !film && idle >= Duration::from_secs(u64::from(minutes) * 60)
}

impl App {
    /// True when something changed on screen.
    fn idle(&mut self, now: Instant) -> bool {
        self.watch_battery(now);
        // A film left paused, or stopped on an error, does not keep the box busy.
        let film = self.playing.as_ref().is_some_and(|s| s.runs()) && !self.standby.asleep && !self.video.position().paused;
        let music = heard(self.cx.music.as_ref().map(|m| m.music.position()));
        let (plays, film) = running(film, music);
        let covers = self.may_cover();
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
        let left = match self.cx.sleep {
            Some(Sleep::At(_, end)) if now >= end => {
                self.sleep_by_choice();
                return true;
            }
            sleep => left_of(sleep, now, film, self.playing.as_ref().and_then(|s| s.left())),
        };
        if warns(left) != self.standby.warned && !self.standby.asleep {
            self.standby.warned = !self.standby.warned;
            return true;
        }
        if !self.standby.asleep
            && sleep_due(self.cx.prefs.settings.power.sleep_idle, plays, quiet(now, self.standby.busy, self.standby.played))
            && !self.stays_up()
        {
            // The TV is told nothing: it may show something else without having said so.
            self.sleep();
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
            if now.saturating_duration_since(standby.moved) < MOVE {
                return false;
            }
            (standby.place, standby.moved) = ((standby.place + 1) % 4, now);
            return true;
        }
        let idle = now.saturating_duration_since(standby.busy);
        standby.saver = covers && saver_due(self.cx.prefs.settings.power.saver, film, idle);
        standby.moved = now;
        standby.saver
    }

    /// The saver never covers the setup, a sign-in code or a failure: without a paired remote,
    /// nothing would bring the picture back.
    fn may_cover(&mut self) -> bool {
        self.signed_in() && self.nav.top_mut().is_some_and(|e| e.failure == 0 && e.page.screen() != Screen::Welcome)
    }

    /// The first setup, or an update on its way: the box does not go to sleep by itself.
    fn stays_up(&mut self) -> bool {
        let top = self.nav.top_mut().map(|e| e.page.screen());
        setting_up(self.cx.client.server().is_some(), top)
            || matches!(self.cx.sys.updates().read().state, State::Downloading(_) | State::Installing)
    }

    /// At start: the TV may be on another input.
    pub(super) fn take_input(&mut self) {
        if self.cx.prefs.settings.power.wake_tv && self.cx.sys.powered_on() {
            self.standby.cec.claim();
        }
    }

    /// The dev script's: as if two hours had gone by, short of the sleep when idle.
    #[cfg(feature = "dev")]
    pub fn pretend_idle(&mut self) {
        self.idle(self.standby.busy.max(self.standby.played) + Duration::from_secs(7_199));
    }

    /// Screen off and nothing plays on; what was there stays.
    pub fn sleep(&mut self) {
        // Before the returns below: music started while asleep stops too.
        self.pause_music();
        self.screen_off();
    }

    fn screen_off(&mut self) {
        // Music left on another output still has its timer to stop it.
        if !heard(self.cx.music.as_ref().map(|m| m.music.position())) {
            self.drop_timer();
        }
        // A Play still waiting would start in the dark, also with music left on another output.
        self.cx.sought.forget();
        if self.standby.asleep {
            return;
        }
        (self.standby.asleep, self.standby.saver, self.standby.by_tv) = (true, false, false);
        self.standby.cec.set_asleep(true);
        self.switch_output(false);
        self.dismiss();
        self.hold_film();
    }

    /// Held even while it loads, and no next episode by itself.
    pub(super) fn hold_film(&mut self) {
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
            self.standby.cec.off();
        }
    }

    pub(crate) fn drop_timer(&mut self) {
        (self.cx.sleep, self.standby.warned) = (None, false);
    }

    /// Calls off a timer that warns; true when the button does nothing else.
    pub(super) fn keep_up(&mut self, key: Option<Key>) -> bool {
        let Some(all) = calls_off(self.standby.warned, key) else { return false };
        self.drop_timer();
        if let Some(session) = &mut self.playing {
            session.watched();
        }
        all
    }

    /// `keep_up` for a button of a device: true when nothing else has to act on it.
    pub(super) fn called_off(&mut self, device: DeviceId, code: u16, key: Option<Key>) -> bool {
        // `stirs` would only wake the picture with it.
        let off = self.standby.warned && self.standby.saver && key == Some(Key::Power);
        if self.keep_up(key) {
            self.wake();
        } else if off {
            self.sleep_by_choice();
        } else {
            return false;
        }
        // Its repeats and release go with it.
        self.standby.waking = Some((device, code));
        true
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

    pub(crate) fn warned(&self) -> bool {
        self.standby.warned
    }

    pub(crate) fn asleep(&self) -> bool {
        self.standby.asleep
    }

    /// Counts as use of the box.
    pub(super) fn used(&mut self) {
        self.standby.busy = Instant::now();
    }

    /// A button or a command: ends standby or the screen saver, false when there was neither.
    pub fn wake(&mut self) -> bool {
        self.used();
        let standby = &mut self.standby;
        if !standby.asleep && !standby.saver {
            return false;
        }
        standby.saver = false;
        if standby.asleep {
            self.leave_standby();
            if self.cx.prefs.settings.power.wake_tv {
                self.standby.cec.wake();
            }
        }
        true
    }

    /// The one way out of standby, whoever ends it.
    fn leave_standby(&mut self) {
        (self.standby.asleep, self.standby.refused) = (false, false);
        self.standby.cec.set_asleep(false);
        self.switch_output(true);
        self.ask_again(super::RETRY);
    }

    /// Takes the buttons that only wake the box.
    pub(super) fn stirs(&mut self, device: DeviceId, code: u16, action: Action) -> bool {
        // "Sleep", which a TV also sends as "power off", never wakes.
        if code == SLEEP && self.standby.asleep {
            return true;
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
        if !self.standby.asleep && !self.standby.saver {
            return false;
        }
        if action == Action::Press {
            self.wake();
            self.standby.waking = Some((device, code));
        }
        true
    }

    pub fn tv(&mut self, event: Event) {
        match event {
            Event::Standby => {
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
            Event::Selected => drop(self.wake()),
            Event::Left => {
                if self.cx.prefs.settings.power.pause_with_tv && !self.standby.asleep {
                    self.pause_tv_music();
                    self.hold_film();
                }
            }
            // Ends the standby the TV began, and leaves the input alone.
            Event::Asked if self.standby.asleep && self.standby.by_tv => {
                self.leave_standby();
                self.standby.cec.answer();
                self.used();
            }
            Event::Asked => {}
            Event::Taken => self.keep_tv_takes_volume(true),
            Event::Refused(key) => {
                self.keep_tv_takes_volume(false);
                self.standby.refused = true;
                self.box_volume_key(key);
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

    /// Sends a volume button to the TV; false when the box has to act on it.
    pub(super) fn tv_volume(&mut self, key: Key) -> bool {
        // A headset or a USB card has its own level.
        let sent = self.heard_on_tv() && self.cx.prefs.settings.power.tv_volume && !self.standby.refused;
        if sent {
            self.standby.cec.volume(key);
        }
        sent
    }

    pub(super) fn restart(&mut self) {
        let sys = self.cx.sys.clone();
        std::thread::spawn(move || {
            if !sys.restart() {
                let _ = slint::invoke_from_event_loop(|| with(|a| a.show_toast(2)));
            }
        });
    }

    pub(super) fn render_standby(&mut self) {
        let Some(window) = self.cx.window.upgrade() else { return };
        let data = window.global::<StandbyData>();
        data.set_asleep(self.standby.asleep);
        data.set_saver(self.standby.saver);
        data.set_warning(self.standby.warned);
        data.set_place(self.standby.place);
        if self.standby.saver
            && let Some(image) = self.backdrop.spec.clone().and_then(|spec| self.cx.images.get(spec))
        {
            data.set_art(image);
        }
        if self.standby.asleep || self.standby.saver || self.standby.warned {
            // The cover is drawn by the UI, which the box stops drawing over a video.
            self.video.overlay(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saver_waits_and_never_covers_a_film() {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        assert!(!saver_due(5, false, minutes(4)));
        assert!(saver_due(5, false, minutes(5)));
        assert!(!saver_due(5, true, minutes(60)), "never over a film that plays");
        assert!(!saver_due(0, false, minutes(60)));
    }

    #[test]
    fn a_tv_going_off_leaves_the_setup_lit() {
        assert!(setting_up(false, Some(Screen::Home)), "no server yet");
        assert!(setting_up(true, Some(Screen::Welcome)) && setting_up(true, Some(Screen::Phone)));
        assert!(!setting_up(true, Some(Screen::Home)) && !setting_up(true, Some(Screen::Who)));
    }

    #[test]
    fn a_button_calls_the_warning_off_and_volume_still_acts() {
        assert_eq!(calls_off(false, Some(Key::Ok)), None);
        assert_eq!(calls_off(true, Some(Key::Ok)), Some(true));
        assert_eq!(calls_off(true, None), Some(true), "an unknown button, or a phone");
        assert_eq!(calls_off(true, Some(Key::VolumeUp)), Some(false));
        assert_eq!(calls_off(true, Some(Key::Power)), Some(false));
    }

    #[test]
    fn leaving_a_film_keeps_the_minutes_and_not_its_end() {
        let minutes = Some(Sleep::after(90));
        assert_eq!(kept_after_leaving(minutes), minutes);
        assert_eq!(kept_after_leaving(Some(Sleep::End)), None);
        assert_eq!(kept_after_leaving(None), None);
    }

    #[test]
    fn a_box_already_asleep_leaves_the_tv_alone() {
        assert!(turns_tv_off(false, true));
        assert!(!turns_tv_off(true, true) && !turns_tv_off(false, false));
    }

    #[test]
    fn a_paused_film_does_not_near_its_end() {
        let (now, film) = (Instant::now(), Some(Duration::from_secs(20)));
        assert_eq!(left_of(Some(Sleep::End), now, true, film), film);
        assert_eq!(left_of(Some(Sleep::End), now, false, film), None);
        assert!(left_of(Some(Sleep::after(15)), now, false, film).is_some(), "minutes run on");
        assert_eq!(left_of(None, now, true, film), None);
    }

    #[test]
    fn the_timer_warns_thirty_seconds_before() {
        assert!(!warns(None) && !warns(Some(Duration::from_secs(31))));
        assert!(warns(Some(Duration::from_secs(30))) && warns(Some(Duration::ZERO)));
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
}
