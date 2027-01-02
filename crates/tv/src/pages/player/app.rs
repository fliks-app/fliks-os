//! The app's side of the player: getting in, getting out, and what arrives for it.

use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_core::livetv::Filter;
use fliks_core::models::Media;
use fliks_core::playback::{self, Player};
use fliks_core::profile::DeviceCaps;
use fliks_core::remote::{Asked, Load};
use fliks_core::tracks::Prefs;
use fliks_core::watch_queue;
use slint::{ComponentHandle, Timer, TimerMode};

use super::controls::Watching;
use super::preview::Sheet;
use super::view;
use super::{AGAIN, Leave, Live, Queue, Session, Target};
use crate::app::{self, App};
use crate::pages::Cmd;
use crate::pages::report::{self, Report};
use crate::prefs;
use crate::{Message, PlayerData, Screen, StageState, Transition, Ui};

const TICK: Duration = Duration::from_millis(250);
/// Presses further apart than this are over: what they moved is written.
const QUIET: Duration = Duration::from_secs(1);
/// The backdrop has faded into the picture by then.
const RELEASE: Duration = Duration::from_millis(500);

/// Releases a session off the UI thread, then says so.
fn release(end: impl FnOnce() + Send + 'static, then: impl FnOnce(&mut App) + Send + 'static) -> JoinHandle<()> {
    std::thread::spawn(move || {
        end();
        let _ = slint::invoke_from_event_loop(move || app::with(then));
    })
}

/// glibc keeps what a film freed, hundreds of MB: given back once the player has let go.
fn give_memory_back() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(2));
        // SAFETY: no preconditions, it takes the allocator's own locks.
        unsafe { libc::malloc_trim(0) };
    });
}

/// The saved place another version or a retry still owes: not once past it, nor where a place was asked.
fn carried(kept: Option<f64>, again: bool, given: bool, at: f64) -> Option<f64> {
    kept.filter(|&kept| again && !given && at < kept)
}

impl App {
    pub fn watch_live(&mut self, channel: i64, filter: Filter) {
        self.close_player();
        self.cx.sought.forget();
        self.players += 1;
        let id = self.players;
        let mut session = Session::new(id, Target { media: 0, episode: None });
        let records = self.cx.live.as_ref().is_some_and(|s| s.recording.is_some());
        session.live = Some(Box::new(Live::new(channel, filter, records)));
        session.timer.start(TimerMode::Repeated, TICK, || app::with(App::player_tick));
        self.video.set_subtitle_delay(0.0);
        self.video.set_subtitle_style(&self.cx.prefs.settings.playback.subtitles);
        self.video.set_speed(1.0);
        self.video.set_zoom(false);
        self.playing = Some(session);
        self.nav.set_kind(Transition::Player);
        let start = move |a: &mut App| {
            a.level_for_new_file();
            let client = a.cx.client.clone();
            let wake = || drop(slint::invoke_from_event_loop(|| app::with(App::player_tick)));
            if let Some(live) = a.playing.as_mut().filter(|p| p.id == id).and_then(|p| p.live.as_mut()) {
                live.start(client, wake);
            }
        };
        // A channel ends the music like a film.
        match self.take_music() {
            Some(music) => self.closing.push(release(move || music.shutdown(), start)),
            None => self.after_closing(start),
        }
    }

    /// Whether a live channel is what plays.
    pub fn watches_live(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.live.is_some())
    }

    /// Lets a channel's session go; `None` for anything else.
    fn leave_live(&mut self, session: &mut Session) -> Option<JoinHandle<()>> {
        let live = session.live.take()?;
        self.video.time_shift(false);
        live.leave()
    }

    pub fn play(&mut self, target: Target) {
        self.launch(target, None, Load::default(), None);
    }

    /// Plays the item `at` of a playlist, then those after it.
    pub fn play_list(&mut self, queue: Rc<Queue>, at: usize) {
        let Some(target) = queue.items.get(at).map(|q| q.target) else { return };
        self.launch(target, None, Load::default(), Some(queue));
    }

    /// `asked` is the command of another app, which may come over a playback.
    pub fn launch(&mut self, target: Target, asked: Option<Asked>, load: Load, queue: Option<Rc<Queue>>) {
        self.cx.sought.forget();
        // A film takes nothing over from a channel.
        if self.watches_live() {
            self.close_player();
        }
        // The remote search would go on under the film, sharing its radio.
        if self.nav.top().is_some_and(|e| e.page.screen() == Screen::Welcome) {
            self.nav.back(Transition::Back);
        }
        if self.playing.is_some() {
            self.playing.iter_mut().for_each(|p| p.put_by(target));
            return self.replace(target, asked, load, queue);
        }
        self.adopt_choices();
        self.players += 1;
        let id = self.players;
        let mut session = Session::new(id, target);
        (session.asked, session.queue) = (asked, queue);
        session.ahead = self.cx.queue().cloned();
        session.likely_file = self.nav.top().and_then(|e| e.page.likely_file(target));
        session.timer.start(TimerMode::Repeated, TICK, || app::with(App::player_tick));
        self.video.set_subtitle_delay(0.0);
        self.video.set_subtitle_style(&self.cx.prefs.settings.playback.subtitles);
        self.video.set_speed(1.0);
        self.video.set_zoom(false);
        self.playing = Some(session);
        self.nav.set_kind(Transition::Player);
        self.describe(id, target.media);
        let start = move |a: &mut App| {
            a.level_for_new_file();
            let (status, prefs, caps) = (a.status(), a.tracks(), a.caps());
            if let Some(p) = a.playing.as_mut().filter(|p| p.id == id) {
                p.start(a.cx.client.clone(), caps, prefs, &a.cx.prefs.settings.playback, &a.memory, status, load);
            }
        };
        // A film ends the music for good, like in every Fliks app.
        match self.take_music() {
            Some(music) => self.closing.push(release(move || music.shutdown(), start)),
            None => self.after_closing(start),
        }
    }

    /// The picks of before the accounts belong to the only one there is.
    pub fn adopt_choices(&mut self) {
        let client = &self.cx.client;
        let (Some(server), Some(user), 1) = (client.server(), client.user(), client.accounts().len()) else { return };
        if let Err(e) = self.memory.adopt(&server, user.id) {
            eprintln!("cannot keep the choices: {e}");
        }
    }

    /// A film the server prepared for another kind of TV is asked for again.
    pub fn follow_hdr(&mut self) {
        if !self.cx.screen.as_ref().is_some_and(fliks_screen::Screen::described) {
            return;
        }
        let caps = self.caps();
        if let Some(playback) = self.playing.as_ref().filter(|p| p.runs()).and_then(|p| p.playback.as_ref()) {
            playback.set_caps(&self.video, caps);
        }
    }

    pub fn caps(&self) -> DeviceCaps {
        let able = self.cx.sys.abilities();
        DeviceCaps {
            name: self.cx.prefs.name().into(),
            hdr10: self.cx.screen.as_ref().is_some_and(fliks_screen::Screen::hdr10),
            h264_4k: able.h264_4k,
            hevc: able.hevc,
            hevc_4k: true,
            max_bitrate: able.max_bitrate,
        }
    }

    /// The signed-in person's preferred languages.
    fn tracks(&self) -> Prefs {
        self.cx.prefs.tracks(&prefs::account(&self.cx.client))
    }

    fn describe(&self, id: u64, media: i64) {
        let client = self.cx.client.clone();
        // An older server, or a refusal: no row and no word.
        std::thread::spawn(move || {
            let reportable = report::offered(&client).is_ok();
            let _ = slint::invoke_from_event_loop(move || {
                app::with(|a| a.playing.iter_mut().filter(|p| p.id == id).for_each(|p| p.reportable = reportable));
            });
        });
        let client = self.cx.client.clone();
        std::thread::spawn(move || {
            let found = client.get::<Media>(&format!("/api/media/{media}"));
            let _ = slint::invoke_from_event_loop(move || {
                app::with(|a| {
                    if let Some(p) = a.playing.as_mut().filter(|p| p.id == id) {
                        p.title = found.ok();
                    }
                });
            });
        });
    }

    pub fn close_player(&mut self) {
        self.close_player_then(|_| {});
    }

    /// `then` runs once the server has released this session and those closed before it.
    pub fn close_player_then(&mut self, then: impl FnOnce(&mut App) + Send + 'static) {
        let Some(mut session) = self.playing.take() else { return self.after_closing(then) };
        self.cx.party.shut_panel();
        self.write_choices(Duration::ZERO);
        self.cx.sought.give_up(session.asked.take());
        self.video.close();
        // The page may not be the one the film was opened from.
        self.nav.set_kind(Transition::Player);
        // The music that may follow plays at its own pace.
        self.video.set_speed(1.0);
        self.nav.due_again(0);
        if session.released {
            self.restore();
        }
        let closed = Instant::now();
        if let Some(release) = self.leave_live(&mut session) {
            self.closing.push(release);
        }
        match session.take() {
            Some(playback) => {
                self.closing.retain(|h| !h.is_finished());
                self.closing.push(release(
                    || playback.shutdown(),
                    move |a| {
                        a.return_once_closed(closed);
                        then(a);
                    },
                ));
            }
            None => {
                self.return_once_closed(closed);
                self.after_closing(then);
            }
        }
    }

    /// Not before the movement is over: the page would change under it.
    fn return_once_closed(&mut self, closed: Instant) {
        match fliks_screen::MOVE.checked_sub(closed.elapsed()) {
            Some(left) => Timer::single_shot(left, || app::with(App::returned_from_player)),
            None => self.returned_from_player(),
        }
    }

    /// The server has the last position: the page under the player reads it again.
    fn returned_from_player(&mut self) {
        if self.playing.is_some() {
            return;
        }
        give_memory_back();
        if let Some(approval) = self.approval.take() {
            return self.approved(approval);
        }
        if let Some(entry) = self.nav.top_mut() {
            self.cx.id = entry.id;
            entry.read = Some(std::time::Instant::now());
            entry.page.returned(true, &mut self.cx);
        }
        self.offer_update();
    }

    /// Another episode, or the same again after a failure: the old session goes first.
    fn replace(&mut self, target: Target, asked: Option<Asked>, mut load: Load, queue: Option<Rc<Queue>>) {
        let Some(old) = self.playing.as_mut() else { return };
        self.video.halt();
        let again = old.target == target;
        let resume = (again && old.position.seconds >= 1.0).then_some(old.position.seconds);
        let given = load.at.is_some();
        load.at = load.at.or(resume).or(old.start_at.filter(|_| again));
        // A retry keeps the version that was playing.
        let playing = old.playback.as_ref().map(|p| p.info().file_id).filter(|&file| again && file > 0);
        load.file = load.file.or(playing);
        self.players += 1;
        let id = self.players;
        let kept = carried(old.kept, again, given, old.position.seconds);
        let mut session = Session::new(id, target);
        (session.asked, session.kept) = (asked, kept);
        session.released = old.released;
        let known = old.target.media == target.media;
        // It reads the old one whole: before its playback and title are taken.
        session.continues(old);
        session.ahead = self.cx.queue().cloned();
        session.title = old.title.take().filter(|_| known);
        let (playback, left) = (old.take(), old.left.take());
        self.cx.sought.give_up(old.asked.take());
        self.video.set_subtitle_delay(0.0);
        if queue.is_some() {
            (session.queue, session.aside) = (queue, None);
        }
        if session.asked.is_some() {
            session.watching = Watching::new(Instant::now());
        }
        session.timer.start(TimerMode::Repeated, TICK, || app::with(App::player_tick));
        if let Some(left) = session.unresolved() {
            self.find_resume(id, left, target);
        }
        self.playing = Some(session);
        if !known {
            self.describe(id, target.media);
        }
        let start = move |a: &mut App| {
            a.level_for_new_file();
            let (status, prefs, caps) = (a.status(), a.tracks(), a.caps());
            if let Some(p) = a.playing.as_mut().filter(|p| p.id == id) {
                p.start(a.cx.client.clone(), caps, prefs, &a.cx.prefs.settings.playback, &a.memory, status, load);
            }
        };
        let client = self.cx.client.clone();
        // After the last position: the server would else still hold the row.
        let drop_row = move || {
            if let Some((list, row)) = left
                && let Err(e) = watch_queue::remove(&client, list, row)
            {
                eprintln!("player: still queued: {e:?}");
            }
        };
        match playback {
            Some(playback) => {
                self.closing.retain(|h| !h.is_finished());
                // Aside: the next title does not wait for it.
                let end = move || {
                    playback.shutdown();
                    std::thread::spawn(drop_row);
                };
                self.closing.push(release(end, start));
            }
            None => {
                std::thread::spawn(drop_row);
                self.after_closing(start);
            }
        }
    }

    /// The next episode of `left`, a show a queued title was sent over before it said what follows.
    fn find_resume(&self, id: u64, left: Target, playing: Target) {
        let (client, Some(episode)) = (self.cx.client.clone(), left.episode) else { return };
        let playing = (left.media == playing.media).then_some(playing.episode).flatten();
        std::thread::spawn(move || {
            // A minute of tries: one failed request does not lose the show.
            let ask = |_| playback::resume_after(&client, left.media, episode, playing).inspect_err(|_| std::thread::sleep(AGAIN)).ok();
            let Some(found) = (0..12).find_map(ask) else { return };
            let _ = slint::invoke_from_event_loop(move || {
                app::with(|a| {
                    if let Some(p) = a.playing.as_mut().filter(|p| p.id == id) {
                        p.resolve(found);
                    }
                });
            });
        });
    }

    pub(crate) fn leave(&mut self, leave: Option<Leave>) {
        match leave {
            Some(Leave::Close) => self.close_player(),
            Some(Leave::Next(target)) => {
                self.playing.iter_mut().for_each(|p| p.pass(target));
                self.replace(target, None, Load::default(), None);
            }
            Some(Leave::Missing(target)) => {
                if self.playing.as_ref().is_some_and(Session::is_queued) {
                    self.cx.cmds.push(Cmd::Toast(Message::NextUnavailable));
                }
                self.replace(target, None, Load::default(), None);
            }
            Some(Leave::Version(file)) => {
                if let Some(target) = self.playing.as_ref().map(|p| p.target) {
                    self.replace(target, None, Load { file: Some(file), ..Load::default() }, None);
                }
            }
            Some(Leave::SoundDelay(steps)) => {
                self.cx.sound.shift_delay(steps, &mut self.cx.prefs.settings.sound);
                self.cx.save_prefs();
                self.apply_sound();
            }
            Some(Leave::Quality(quality)) => {
                self.cx.prefs.settings.playback.quality = quality;
                self.cx.save_prefs();
            }
            Some(Leave::Subtitles(style)) => {
                self.cx.prefs.settings.playback.subtitles = style;
                self.video.set_subtitle_style(&style);
                self.cx.save_prefs();
            }
            Some(switch @ (Leave::Night | Leave::Voices)) => {
                let sound = &mut self.cx.prefs.settings.sound;
                if matches!(switch, Leave::Night) {
                    sound.night ^= true;
                } else {
                    sound.voices ^= true;
                }
                self.cx.save_prefs();
                self.apply_sound();
            }
            Some(Leave::Report(report, row)) => self.report_problem(report, row),
            Some(Leave::Queue) => self.open_queue(None),
            Some(Leave::Toast(message)) => self.cx.cmds.push(Cmd::Toast(message)),
            Some(Leave::SignIn) => self.expired(),
            Some(Leave::Party(Some(wish))) => self.party_wish(wish),
            Some(Leave::Party(None)) => self.party_ended(),
            Some(Leave::PartyPanel) => self.party_panel(),
            None => {}
        }
    }

    /// The player's list of reasons is no page to answer to: the toast says how it went.
    fn report_problem(&mut self, report: Report, row: usize) {
        let Some((path, body)) = report.request(row) else { return };
        let client = self.cx.client.clone();
        std::thread::spawn(move || {
            let answer = report::post(&client, &path, &body);
            let _ = slint::invoke_from_event_loop(move || app::with(|a| a.cx.cmds.push(report::outcome(answer))));
        });
    }

    pub fn player_tick(&mut self) {
        let Some(session) = self.playing.as_mut() else { return };
        let mut sheet = None;
        session.sound_delay = self.cx.sound.delay(&self.cx.prefs.settings.sound);
        session.style = self.cx.prefs.settings.playback.subtitles;
        (session.night, session.voices) = (self.cx.prefs.settings.sound.night, self.cx.prefs.settings.sound.voices);
        let leave = session.tick(&mut self.video, &mut sheet);
        session.follow_delay(&self.cx.client, &self.memory, &self.video);
        let failed = session.unanswered();
        let (id, due) = (session.id, !session.released && session.picture_since.is_some_and(|at| at.elapsed() >= RELEASE));
        if let Some(file) = sheet.filter(|_| self.cx.sys.abilities().seek_pictures) {
            let client = self.cx.client.clone();
            std::thread::spawn(move || {
                let sheet = Sheet::load(&client, file);
                let _ = slint::invoke_from_event_loop(move || {
                    app::with(|a| {
                        if let Some(p) = a.playing.as_mut().filter(|p| p.id == id) {
                            p.sheet = sheet;
                        }
                    });
                });
            });
        }
        if due {
            session.released = true;
            self.release_pictures();
        }
        if let Some(id) = failed {
            self.settle(id, Some("load_failed"));
        }
        self.write_choices(QUIET);
        self.leave(leave);
    }

    fn write_choices(&mut self, quiet: Duration) {
        if let Err(e) = self.memory.settle(quiet) {
            eprintln!("cannot keep the choices: {e}");
        }
    }

    pub fn player_key(&mut self, key: Key) {
        let Some(session) = self.playing.as_mut() else { return };
        if key == Key::Home {
            self.close_player();
            return self.key(key);
        }
        let leave = session.key(key, &self.cx.client, &mut self.memory, &mut self.video);
        self.leave(leave);
        // A seek or a pause is news for the session.
        self.player_tick();
    }

    /// Draws the player over the pages; false when there is none.
    pub fn render_player(&mut self) -> bool {
        let Some(window) = self.cx.window.upgrade() else { return false };
        let stage = window.global::<StageState>();
        stage.set_player(self.playing.is_some());
        let picture = self.playing.is_some() && self.video.has_picture();
        stage.set_picture(picture);
        if let Some(screen) = &self.cx.screen {
            screen.leave_backdrop(self.playing.is_some(), picture);
        }
        let Some(session) = self.playing.as_mut() else {
            view::hidden(&window);
            self.video.overlay(true);
            return false;
        };
        window.global::<Ui>().set_confirm(-1);
        session.render(&window, &self.video, self.cx.client.user().as_ref());
        let data = window.global::<PlayerData>();
        let drawn = !self.video.has_picture()
            || self.queue_shown()
            || self.cx.party.drawn()
            || data.get_shown()
            || data.get_stats()
            || data.get_loading()
            || data.get_skip()
            || data.get_menu() != 0
            || data.get_next_in() >= 0
            || data.get_next_waits() > 0
            || !data.get_lower().is_empty()
            || data.get_trouble() != 0
            || self.toast.1
            || self.volume.shown;
        self.video.overlay(drawn);
        true
    }

    /// Waits for every session to be released: the app is about to exit.
    pub fn end_playback(&mut self) {
        self.video.stop();
        if let Some(mut session) = self.playing.take() {
            if let Some(release) = self.leave_live(&mut session) {
                let _ = release.join();
            }
            if let Some(playback) = session.take() {
                playback.shutdown();
            }
        }
        self.end_music();
        self.write_choices(Duration::ZERO);
        for release in self.closing.drain(..) {
            let _ = release.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use fliks_core::api::Client;
    use fliks_core::memory::Memory;
    use fliks_core::playback::{Quality, Status};

    use super::*;

    #[test]
    fn a_session_starts_at_the_kept_quality() {
        let dir = std::env::temp_dir().join(format!("fliks-tv-quality-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = Arc::new(Client::open(dir.join("session.json")).unwrap());
        let memory = Memory::open(dir.join("choices.json"));
        let kept = prefs::Playback { quality: Some("720p".into()), ..Default::default() };
        let caps = DeviceCaps { name: "Box".into(), hdr10: false, h264_4k: false, hevc: true, hevc_4k: true, max_bitrate: 0 };
        let mut session = Session::new(1, Target { media: 5, episode: None });
        session.start(client, caps, Prefs::default(), &kept, &memory, Status::default(), Load::default());
        assert_eq!(session.quality.as_deref(), Some("720p"));
        session.take().unwrap().shutdown();
        // The one taken from the offer comes before it.
        session.lowered = Some("480p".into());
        let client = Arc::new(Client::open(dir.join("session.json")).unwrap());
        let caps = DeviceCaps { name: "Box".into(), hdr10: false, h264_4k: false, hevc: true, hevc_4k: true, max_bitrate: 0 };
        session.start(client, caps, Prefs::default(), &kept, &memory, Status::default(), Load::default());
        assert_eq!(session.quality.as_deref(), Some("480p"));
        session.take().unwrap().shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_saved_place_follows_the_same_title_only_while_it_is_owed() {
        assert_eq!(carried(Some(125.0), true, false, 115.0), Some(125.0));
        assert_eq!(carried(Some(125.0), true, false, 0.0), Some(125.0), "nothing opened yet");
        assert_eq!(carried(Some(125.0), true, true, 60.0), None, "the phone gave a place");
        assert_eq!(carried(Some(125.0), true, false, 130.0), None);
        assert_eq!(carried(Some(125.0), false, false, 0.0), None, "another title");
    }

    #[test]
    fn the_best_quality_of_the_list_is_kept_as_none() {
        let rungs = ["original", "720p"].map(|id| Quality { id: id.into(), ..Default::default() });
        let mut session = Session::new(1, Target { media: 5, episode: None });
        let mut keeps = |row| match session.pick_quality(row, &rungs) {
            Leave::Quality(kept) => kept,
            _ => panic!("no quality"),
        };
        assert_eq!([keeps(0), keeps(1), keeps(2)], [None, None, Some("720p".into())]);
    }
}
