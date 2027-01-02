//! The party this box is in: its events, the player that follows it, and what is asked of the server.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_core::models::Media;
use fliks_core::music::player::Start;
use fliks_core::music::queue::{Queue, Song};
use fliks_core::party::clock::{Clock, ping};
use fliks_core::party::drive::{self, Driver, Order, Seen, Wish};
use fliks_core::party::room::{Effect, Live, Room};
use fliks_core::party::stream::{self, Signal};
use fliks_core::party::{self, Item, Message, Party, Reactions, Refusal, State as Mode, System};
use fliks_core::playback::Player;
use fliks_core::remote::Load;
use serde_json::{Value, json};
use slint::{ComponentHandle, Image, SharedString, Timer, TimerMode, VecModel};

use super::{App, music, with};
use crate::cursor::Cursor;
use crate::draw::{self, sync};
use crate::images::{Fit, Spec};
use crate::pages::Cx;
use crate::pages::party::{Act, Data, PartyPage, View, rows, word};
use crate::pages::player::Target;
use crate::sheet::{Sheet, Shown};
use crate::{AppWindow, Bubble, Cheer, PartyData, Word};

const TICK: Duration = Duration::from_millis(250);
const RETRY: Duration = Duration::from_secs(2);
const SAID: Duration = Duration::from_secs(6);
const CHEERED: Duration = Duration::from_secs(4);
const NOTICE: Duration = Duration::from_secs(5);
/// Bubbles and emojis on screen at once.
const SHOWN: usize = 4;
/// Emojis offered in the panel: as many as fit its width.
const STRIP: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Join(i64),
    Leave,
    /// `setItem`, `next` or `previous`.
    Intent(&'static str, Option<Item>),
    Resync,
    React(String),
    Say(String),
    Create(Value),
    Send(Change),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub id: i64,
    pub method: &'static str,
    pub tail: String,
    pub body: Option<Value>,
}

#[derive(Default)]
pub struct State {
    /// The server has watch parties: their button is in the top bar.
    pub available: bool,
    pub may_create: bool,
    pub joined: Option<Joined>,
    panel: Option<Panel>,
    reactions: Reactions,
    notice: Option<(String, Instant)>,
    bubbles: Vec<(Bubble, Instant)>,
    cheers: Vec<(String, String, Instant)>,
    joins: u64,
    timer: Timer,
    bubble_rows: Rc<VecModel<Bubble>>,
    cheer_rows: Rc<VecModel<Cheer>>,
    strip: Rc<VecModel<Image>>,
    sheet: Shown,
}

impl State {
    /// The panel goes with the player it is over.
    pub fn shut_panel(&mut self) {
        self.panel = None;
    }

    /// Something of it is on screen.
    pub fn drawn(&self) -> bool {
        self.panel.is_some() || self.notice.is_some() || !self.bubbles.is_empty() || !self.cheers.is_empty()
    }
}

pub struct Joined {
    pub room: Room,
    /// The server took the join.
    pub joined: bool,
    pub device: String,
    join: u64,
    turn: u64,
    on: Arc<AtomicBool>,
    clock: Clock,
    driver: Driver,
    /// What the player was given.
    showing: Option<Item>,
    /// A track is on its way to the music player.
    loading: bool,
    /// The serial of the state under which the title ended here.
    ended: Option<u64>,
    /// Wakes the driver at a scheduled start.
    start: Timer,
    /// Asks for the join again, later after each join that `failed`.
    retry: Timer,
    failed: u32,
}

impl Drop for Joined {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Relaxed);
    }
}

struct Panel {
    views: Vec<View>,
    cursor: Cursor<Act>,
    offset: f32,
    /// The emoji in focus, above the rows.
    strip: Option<usize>,
}

impl Panel {
    fn new() -> Self {
        Self { views: vec![View::Panel], cursor: Cursor::default(), offset: 0.0, strip: None }
    }

    /// Its rows, without what needs a page: a keyboard, or the people to invite.
    fn rows(&mut self, cx: &Cx) -> (String, Vec<(crate::Row, Option<Act>)>) {
        let Some(view) = self.views.last() else { return Default::default() };
        let (heading, mut rows) = rows(view, &Data::default(), cx);
        rows.retain(|(_, act)| !matches!(act, Some(Act::Edit(_) | Act::Go(View::Invite(_)))));
        self.cursor.set_back(rows.iter().filter_map(|(_, act)| act.clone()).collect());
        (heading, rows)
    }

    fn go(&mut self, view: View) {
        self.views.push(view);
        (self.cursor, self.offset) = (Cursor::default(), 0.0);
    }

    /// False when there is nothing left to show.
    fn back(&mut self) -> bool {
        self.views.pop();
        (self.cursor, self.offset) = (Cursor::default(), 0.0);
        !self.views.is_empty()
    }
}

fn target(item: &Item) -> Target {
    Target { media: item.media_id, episode: item.episode_id }
}

/// Longer after each failure, up to half a minute.
fn retry_in(failed: u32) -> Duration {
    RETRY * (1 << failed.saturating_sub(1).min(4))
}

/// Forgets what the player was given once the party is past it: the title to close when nothing runs.
fn past(live: &Live, ended: &mut Option<u64>, showing: &mut Option<Item>) -> Option<Item> {
    // First: a programme over still has its title in the player.
    if live.state == Mode::Idle {
        *ended = None;
        return showing.take();
    }
    // Played again after its end: the player is given it anew.
    if ended.is_some_and(|serial| serial != live.serial) {
        (*ended, *showing) = (None, None);
    }
    None
}

/// The chat line the server writes by itself; `None` for those not shown.
pub fn said(cx: &Cx, system: &System, party: &Party) -> Option<String> {
    let by = system.by.clone().unwrap_or_default();
    let (line, arg) = match system.kind.as_str() {
        "joined" => (Word::Joined, by),
        "left" => (Word::Left, by),
        "paused" => (Word::PausedBy, by),
        "resumed" => (Word::Resumed, by),
        "seeked" => (Word::Seeked, by),
        "kicked" => (Word::Kicked, by),
        "queue_ended" => (Word::QueueEnded, by),
        "host_changed" => (Word::HostChanged, system.args["username"].as_str().map_or(by, Into::into)),
        "item_changed" => {
            let now = party.item.as_ref().map(|i| i.title.clone()).unwrap_or_default();
            (Word::ItemChanged, system.args["title"].as_str().map_or(now, Into::into))
        }
        _ => return None,
    };
    Some(word(cx, line, &arg))
}

fn refused(refusal: &Refusal) -> (Word, String) {
    let line = match refusal.key.as_str() {
        "party.error_host_only" => Word::HostOnly,
        "party.error_no_access" => Word::NoAccess,
        "party.error_member_no_access" => Word::MemberNoAccess,
        "party.error_rate_limited" => Word::Rate,
        "party.error_vote_tie" => Word::VoteTie,
        "party.error_no_item" => Word::NoItem,
        "party.error_in_programme" => Word::Duplicate,
        "party.error_queue_full" | "party.error_proposals_full" => Word::Full,
        "party.error_ended" => Word::Ended,
        _ => Word::Failed,
    };
    (line, refusal.names.join(", "))
}

/// `work` on a thread, then `done` with its answer.
fn ask<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut App, T) + Send + 'static) {
    std::thread::spawn(move || {
        let answer = work();
        let _ = slint::invoke_from_event_loop(move || with(|a| done(a, answer)));
    });
}

impl App {
    /// Whether this server has watch parties, and what this account may do with them.
    pub fn probe_parties(&mut self) {
        let (client, turn) = (self.cx.client.clone(), self.cx.client.turn());
        let work = move || {
            let found = party::list(&client).ok()?;
            let may = found.is_some() && party::may_create(&client).unwrap_or(false);
            let reactions = found.is_some().then(|| party::reactions(&client).ok()).flatten();
            Some((found.is_some(), may, reactions.unwrap_or_default()))
        };
        ask(work, move |a, found| {
            if let Some((available, may_create, reactions)) = found.filter(|_| turn == a.cx.client.turn()) {
                let party = &mut a.cx.party;
                (party.available, party.may_create, party.reactions) = (available, may_create, reactions);
            }
        });
    }

    pub fn party_ask(&mut self, what: Ask) {
        match what {
            Ask::Join(id) => self.party_join(id),
            Ask::Leave => self.party_leave(true),
            Ask::Intent(action, item) => self.party_intent(action, None, item.map(|i| i.named())),
            Ask::Resync => {
                if let Some(joined) = &mut self.cx.party.joined {
                    joined.driver.reset();
                    self.party_refetch();
                }
            }
            Ask::Say(text) => self.party_post("/messages", json!({"text": text})),
            Ask::React(emoji) => self.party_post("/reactions", json!({"emoji": emoji})),
            Ask::Create(body) => self.party_create(body),
            Ask::Send(change) => self.party_send(change),
        }
    }

    fn party_notice(&mut self, line: Word, arg: &str) {
        self.cx.party.notice = Some((word(&self.cx, line, arg), Instant::now()));
        self.party_clock();
    }

    fn party_clock(&mut self) {
        if !self.cx.party.timer.running() {
            self.cx.party.timer.start(TimerMode::Repeated, TICK, || with(App::party_tick));
        }
    }

    fn party_join(&mut self, id: i64) {
        if self.cx.party.joined.as_ref().is_some_and(|j| j.room.party.id == id) {
            return;
        }
        self.party_leave(true);
        self.cx.party.joins += 1;
        let (join, client, on) = (self.cx.party.joins, self.cx.client.clone(), Arc::new(AtomicBool::new(true)));
        let device = party::device(&client);
        let (listening, as_device, alive) = (client.clone(), device.clone(), on.clone());
        let name = self.cx.prefs.name().to_string();
        let language = if self.cx.prefs.french() { "fr" } else { "en" };
        std::thread::spawn(move || {
            stream::listen(&listening, &as_device, &name, language, &alive, move |signal| {
                let _ = slint::invoke_from_event_loop(move || with(|a| a.party_signal(join, signal)));
            });
        });
        let alive = on.clone();
        std::thread::spawn(move || {
            // Three at once for a first offset, then one a minute.
            for turn in 0.. {
                if !alive.load(Ordering::Relaxed) {
                    return;
                }
                if let Ok(exchange) = ping(&client) {
                    let _ = slint::invoke_from_event_loop(move || {
                        with(|a| {
                            let (t0, t1, t2, t3) = exchange;
                            a.cx.party.joined.iter_mut().filter(|j| j.join == join).for_each(|j| j.clock.add(t0, t1, t2, t3));
                        });
                    });
                }
                std::thread::sleep(Duration::from_secs(if turn < 2 { 1 } else { 60 }));
            }
        });
        self.cx.party.joined = Some(Joined {
            room: Room::new(Party { id, ..Party::default() }),
            joined: false,
            device,
            join,
            turn: self.cx.client.turn(),
            on,
            clock: Clock::default(),
            driver: Driver::default(),
            showing: None,
            loading: false,
            ended: None,
            start: Timer::default(),
            retry: Timer::default(),
            failed: 0,
        });
        self.party_clock();
    }

    fn party(&mut self, join: u64) -> Option<&mut Joined> {
        self.cx.party.joined.as_mut().filter(|j| j.join == join)
    }

    fn party_signal(&mut self, join: u64, signal: Signal) {
        if self.party(join).is_none() {
            return;
        }
        match signal {
            // Also after a drop, which made this member away.
            Signal::Up => self.party_enter(join),
            Signal::Down => {}
            Signal::Event(event) => {
                let Some(joined) = self.party(join) else { return };
                for effect in joined.room.apply(event) {
                    self.party_effect(effect);
                }
                self.party_sync();
            }
        }
    }

    fn party_enter(&mut self, join: u64) {
        let client = self.cx.client.clone();
        let Some(joined) = self.party(join) else { return };
        let (id, turn, body) = (joined.room.party.id, joined.turn, json!({"deviceId": joined.device}));
        ask(move || party::change(&client, turn, id, "POST", "/join", Some(&body)), move |a, answer| a.party_entered(join, answer));
    }

    fn party_entered(&mut self, join: u64, answer: Result<Value, Refusal>) {
        let Some(joined) = self.party(join) else { return };
        match answer {
            Ok(party) => {
                joined.retry.stop();
                joined.failed = 0;
                let first = !std::mem::replace(&mut joined.joined, true);
                let party = serde_json::from_value::<Party>(party).ok().filter(|p| p.id == joined.room.party.id);
                if !party.is_some_and(|p| joined.room.snapshot(p)) {
                    self.party_refetch();
                }
                self.party_queue();
                if first {
                    self.party_sync();
                }
            }
            Err(e) if e.ends_the_join() => {
                let (line, names) = refused(&e);
                self.party_leave(false);
                self.party_notice(line, &names);
                self.returned();
            }
            Err(e) => {
                // A stream the server does not know yet soon is, and is no news to the viewer.
                let news = e.key != "party.error_no_connection";
                joined.failed += u32::from(news);
                let failed = joined.failed;
                joined.retry.start(TimerMode::SingleShot, retry_in(failed), move || with(|a| a.party_enter(join)));
                if news && failed == 1 {
                    self.party_notice(Word::Failed, "");
                }
            }
        }
    }

    fn party_refetch(&mut self) {
        let Some(joined) = &self.cx.party.joined else { return };
        let (client, join, id) = (self.cx.client.clone(), joined.join, joined.room.party.id);
        ask(
            move || party::get(&client, id),
            move |a, found| {
                if let (Ok(party), Some(joined)) = (found, a.party(join)) {
                    // Overtaken by an event: what it missed is still to be read.
                    if !joined.room.snapshot(party) {
                        return a.party_refetch();
                    }
                    a.party_sync();
                }
            },
        );
    }

    fn party_queue(&mut self) {
        let Some(joined) = &self.cx.party.joined else { return };
        let (client, join, id) = (self.cx.client.clone(), joined.join, joined.room.party.id);
        ask(
            move || party::programme(&client, id),
            move |a, found| {
                if let (Ok(queue), Some(joined)) = (found, a.party(join)) {
                    joined.room.queue = queue;
                }
            },
        );
    }

    fn party_effect(&mut self, effect: Effect) {
        match effect {
            Effect::Refetch => self.party_refetch(),
            Effect::LoadQueue => self.party_queue(),
            Effect::Closed { reason, .. } => {
                let line = match reason.as_str() {
                    "kicked" => Word::WasKicked,
                    "expired" => Word::Expired,
                    _ => Word::Ended,
                };
                self.party_leave(false);
                self.party_notice(line, "");
                self.returned();
            }
            Effect::Message(Message { system, username, text, .. }) => {
                let Some(joined) = &self.cx.party.joined else { return };
                let bubble = match system {
                    Some(system) => said(&self.cx, &system, &joined.room.party).map(|line| Bubble { who: "".into(), text: line.into() }),
                    None => Some(Bubble { who: username.unwrap_or_default().into(), text: text.into() }),
                };
                self.cx.party.bubbles.extend(bubble.map(|b| (b, Instant::now())));
                let over = self.cx.party.bubbles.len().saturating_sub(SHOWN);
                self.cx.party.bubbles.drain(..over);
            }
            Effect::Reaction { username, emoji } => {
                let Some(url) = self.cx.party.reactions.animations.get(&emoji).cloned() else { return };
                self.cx.party.cheers.push((url, username, Instant::now()));
                let over = self.cx.party.cheers.len().saturating_sub(SHOWN);
                self.cx.party.cheers.drain(..over);
            }
        }
    }

    pub fn party_tick(&mut self) {
        let party = &mut self.cx.party;
        party.bubbles.retain(|(_, at)| at.elapsed() < SAID);
        party.cheers.retain(|(.., at)| at.elapsed() < CHEERED);
        party.notice = party.notice.take().filter(|(_, at)| at.elapsed() < NOTICE);
        if party.joined.is_none() && !party.drawn() {
            party.timer.stop();
        }
        self.party_sync();
    }

    /// Holds the player to the party: its title, its place, playing or not.
    pub fn party_sync(&mut self) {
        let Some(joined) = &mut self.cx.party.joined else { return };
        if joined.turn != self.cx.client.turn() {
            return self.party_leave(false);
        }
        if !joined.joined || joined.loading {
            return;
        }
        // The viewer closed the player, or started something else.
        if let Some(item) = &joined.showing {
            let held = if item.track() {
                self.cx.music.as_ref().is_some_and(|m| Some(m.music.song().item) == item.item_id)
            } else {
                self.playing.as_ref().is_some_and(|s| s.party && s.target == target(item))
            };
            if !held {
                self.party_leave(true);
                return self.returned_unless_playing();
            }
        }
        let Some(joined) = &mut self.cx.party.joined else { return };
        let Some(live) = joined.room.live else { return };
        let over = past(&live, &mut joined.ended, &mut joined.showing);
        if live.state == Mode::Idle {
            if let Some(item) = over {
                self.party_close(&item);
            }
            return;
        }
        let Some(item) = joined.room.party.item.clone() else { return };
        if item.hidden {
            self.party_leave(true);
            return self.party_notice(Word::NoAccess, "");
        }
        if !joined.showing.as_ref().is_some_and(|shown| shown.same(&item)) {
            return self.party_load(item, live);
        }
        let now = joined.clock.server_ms();
        let track = item.track();
        let (position, ready) = match (track, &self.cx.music) {
            (true, Some(m)) => (m.music.position(), !m.music.waiting()),
            (true, None) => return,
            (false, _) => (self.video.position(), self.video.has_picture()),
        };
        let seen = Seen {
            // A title that ended waits for the group.
            ready: ready && joined.ended.is_none(),
            position: position.seconds,
            paused: position.paused,
            stalled: self.video.stalled(),
            seeking: self.video.seeking(),
        };
        let orders = joined.driver.tick(&live, now, seen);
        if let Some(wait) = Driver::starts_in(&live, now).filter(|_| !joined.start.running()) {
            joined.start.start(TimerMode::SingleShot, Duration::from_millis(wait as u64), || with(App::party_sync));
        }
        for order in orders {
            self.party_order(order, track);
        }
    }

    fn party_order(&mut self, order: Order, track: bool) {
        match order {
            Order::Speed(speed) => self.video.set_speed(speed),
            Order::Report(status, position) => {
                let Some(joined) = &self.cx.party.joined else { return };
                let body = json!({"status": status, "position": position, "rttMs": joined.clock.rtt_ms()});
                self.party_post("/status", body);
            }
            Order::Play | Order::Pause => {
                let paused = order == Order::Pause;
                if track {
                    if let Some(m) = &mut self.cx.music {
                        m.music.set_paused(&mut self.video, paused);
                    }
                } else if let Some(session) = &mut self.playing {
                    session.set_paused(&mut self.video, paused);
                }
            }
            Order::Seek(to) => {
                if track {
                    if let Some(m) = &mut self.cx.music {
                        m.music.seek(&mut self.video, to);
                    }
                } else if let Some(session) = &mut self.playing {
                    session.go_to(&mut self.video, to);
                }
            }
        }
    }

    fn party_load(&mut self, item: Item, live: Live) {
        // A karaoke stage opened on other music would filter the party's track.
        if item.track() && !self.party_has_music() {
            while self.on_stage() {
                self.back();
            }
            // Before the track is there to be held or keyed by what is left of it.
            self.karaoke_sync();
        }
        let Some(joined) = &mut self.cx.party.joined else { return };
        joined.driver.reset();
        joined.ended = None;
        joined.showing = None;
        let (join, at) = (joined.join, drive::position(&live, joined.clock.server_ms()));
        if item.track() {
            joined.loading = true;
            let client = self.cx.client.clone();
            let work = move || {
                let album = client.get::<Media>(&format!("/api/media/{}", item.media_id)).ok();
                let song = album.and_then(|a| a.tracks().iter().find(|t| Some(t.item_id) == item.item_id).and_then(|t| t.song()));
                (item, song)
            };
            return ask(work, move |a, (item, song)| a.party_song(join, item, song, at));
        }
        joined.showing = Some(item.clone());
        // A catch-up speed does not carry over to the next title.
        self.video.set_speed(1.0);
        let load = Load {
            media: item.media_id,
            episode: item.episode_id,
            file: item.media_file_id,
            at: Some(at),
            paused: true,
            ..Load::default()
        };
        self.launch(target(&item), None, load, None);
        if let Some(session) = &mut self.playing {
            session.party = true;
        }
    }

    fn party_song(&mut self, join: u64, item: Item, song: Option<Song>, at: f64) {
        if self.party(join).is_none() {
            return;
        }
        let Some(queue) = song.and_then(|s| Queue::new(vec![s], 0)) else {
            self.party_leave(true);
            return self.party_notice(Word::NoAccess, "");
        };
        self.close_player_then(move |a| {
            if a.party(join).is_none() {
                return;
            }
            a.start_music(queue, Start { at: Some(at), paused: true }, None);
            if let Some(joined) = a.party(join) {
                (joined.showing, joined.loading) = (Some(item), false);
            }
        });
    }

    /// Ends what the party was playing.
    fn party_close(&mut self, item: &Item) {
        if item.track() {
            self.end_music();
        } else if self.playing.as_ref().is_some_and(|s| s.party) {
            self.close_player();
        }
    }

    fn returned_unless_playing(&mut self) {
        if self.playing.is_none() {
            self.returned();
        }
    }

    /// `tell`: the server does not know yet.
    pub fn party_leave(&mut self, tell: bool) {
        let Some(mut joined) = self.cx.party.joined.take() else { return };
        self.cx.party.panel = None;
        self.cx.party.bubbles.clear();
        self.cx.party.cheers.clear();
        if let Some(session) = &mut self.playing {
            session.party = false;
        }
        if let Some(item) = joined.showing.take() {
            // Only what is still the party's.
            let held = if item.track() {
                self.cx.music.as_ref().is_some_and(|m| Some(m.music.song().item) == item.item_id)
            } else {
                self.playing.as_ref().is_some_and(|s| s.target == target(&item))
            };
            if held && item.track() {
                self.end_music();
            } else if held {
                self.close_player();
            }
        }
        if tell && joined.turn == self.cx.client.turn() {
            let (client, id, body) = (self.cx.client.clone(), joined.room.party.id, json!({"deviceId": joined.device}));
            let turn = joined.turn;
            std::thread::spawn(move || drop(party::change(&client, turn, id, "POST", "/leave", Some(&body))));
        }
    }

    /// A change to the joined party, made as this device.
    fn party_post(&mut self, tail: &'static str, mut body: Value) {
        let Some(joined) = &self.cx.party.joined else { return };
        body["deviceId"] = joined.device.clone().into();
        let change = Change { id: joined.room.party.id, method: "POST", tail: tail.into(), body: Some(body) };
        // A status lost is said again at the next one.
        if tail == "/status" {
            let (client, turn) = (self.cx.client.clone(), joined.turn);
            std::thread::spawn(move || drop(party::change(&client, turn, change.id, change.method, &change.tail, change.body.as_ref())));
        } else {
            self.party_send(change);
        }
    }

    fn party_send(&mut self, change: Change) {
        let (client, turn) = (self.cx.client.clone(), self.cx.client.turn());
        let work = move || {
            let answer = party::change(&client, turn, change.id, change.method, &change.tail, change.body.as_ref());
            (change, answer)
        };
        ask(work, |a, (change, answer)| match answer {
            Ok(_) => {
                if change.method == "POST" && matches!(change.tail.as_str(), "/programme/items" | "/proposals") {
                    a.party_notice(Word::Added, "");
                }
                if change.tail == "/quit" && a.cx.party.joined.as_ref().is_some_and(|j| j.room.party.id == change.id) {
                    a.party_leave(false);
                }
                // A room says its changes itself; the other pages are read again.
                if !matches!(change.tail.as_str(), "/messages" | "/reactions" | "/status") {
                    a.returned_unless_playing();
                }
            }
            Err(e) => {
                let (line, names) = refused(&e);
                a.party_notice(line, &names);
            }
        });
    }

    fn party_create(&mut self, body: Value) {
        let (client, turn) = (self.cx.client.clone(), self.cx.client.turn());
        let from = self.nav.top().map(|e| e.id);
        let now = body.get("scheduledAt").is_none();
        let work = move || party::send(&client, turn, "POST", "/api/parties", Some(&body));
        ask(work, move |a, answer| match answer {
            Ok(made) => {
                // Not when the form was left meanwhile.
                let Some(id) = made["id"].as_i64().filter(|_| a.nav.top().map(|e| e.id) == from) else { return };
                a.back();
                a.open(Box::new(PartyPage::new(View::Party(id))), crate::Transition::Forward);
                // A party for now is created to be in it.
                if now {
                    a.party_join(id);
                }
            }
            Err(e) => {
                let (line, names) = refused(&e);
                a.party_notice(line, &names);
            }
        });
    }

    pub fn party_wish(&mut self, wish: Wish) {
        let Some(live) = self.cx.party.joined.as_ref().and_then(|j| j.room.live) else { return };
        let Some((action, position)) = drive::intent(live.state, wish) else { return };
        self.party_intent(action, position, None);
    }

    fn party_intent(&mut self, action: &'static str, position: Option<f64>, item: Option<Value>) {
        let Some(joined) = &self.cx.party.joined else { return };
        let mut body = json!({"deviceId": joined.device, "action": action, "baseRev": joined.room.rev()});
        if let Some(position) = position {
            body["position"] = position.into();
        }
        if let Some(item) = item {
            body["item"] = item;
        }
        let (client, turn, id) = (self.cx.client.clone(), joined.turn, joined.room.party.id);
        let work = move || party::change(&client, turn, id, "POST", "/intent", Some(&body));
        ask(work, move |a, answer| match answer {
            Ok(_) => {}
            // Behind the party: read it again rather than say so.
            Err(e) if e.key == "party.error_stale" => a.party_refetch(),
            // An end the server does not count is no news to the viewer.
            Err(_) if action == "ended" => {}
            Err(e) => {
                let (line, names) = refused(&e);
                a.party_notice(line, &names);
            }
        });
    }

    /// The title reached its end here: the server moves the programme on.
    pub fn party_ended(&mut self) {
        let Some(joined) = &mut self.cx.party.joined else { return };
        let (Some(item), Some(live)) = (&joined.showing, joined.room.live) else { return };
        // Its row id too: two tracks of an album differ by nothing else.
        let named = item.named();
        if joined.ended.replace(live.serial).is_some() {
            return;
        }
        self.party_intent("ended", None, Some(named));
    }

    /// Whether the music that plays is the party's.
    pub fn party_has_music(&self) -> bool {
        let Some(shown) = self.cx.party.joined.as_ref().and_then(|j| j.showing.as_ref()) else { return false };
        shown.track() && self.cx.music.as_ref().is_some_and(|m| Some(m.music.song().item) == shown.item_id)
    }

    /// A button of the music player in a party; false when it is the player's own to do.
    pub fn party_music(&mut self, act: music::Do) -> bool {
        if !self.party_has_music() {
            return false;
        }
        match act {
            music::Do::Toggle => self.party_wish(Wish::Toggle),
            music::Do::Seek(to) => self.party_wish(Wish::Seek(to)),
            music::Do::Next => self.party_intent("next", None, None),
            music::Do::Previous => self.party_intent("previous", None, None),
            music::Do::Stop => return false,
            // One song at a time: the party has the order, and no pause of its own.
            music::Do::Go(_) | music::Do::Shuffle | music::Do::Repeat | music::Do::Sleep => {}
            // An episode's and a book's only.
            music::Do::Jump(_) | music::Do::Speed => {}
        }
        true
    }

    pub fn party_panel(&mut self) {
        self.cx.party.panel = Some(Panel::new());
    }

    /// Takes the keys while the panel is over the film.
    pub fn party_panel_key(&mut self, key: Key) -> bool {
        let strip = self.cx.party.joined.as_ref().filter(|j| j.room.party.reactions_enabled);
        let offered = strip.map_or(0, |_| self.cx.party.reactions.defaults.len().min(STRIP));
        let Some(mut panel) = self.cx.party.panel.take() else { return false };
        if !matches!(key, Key::Up | Key::Down | Key::Left | Key::Right | Key::Ok | Key::Back | Key::Menu) {
            self.cx.party.panel = Some(panel);
            return false;
        }
        panel.rows(&self.cx);
        let mut open = true;
        match (key, panel.strip) {
            (Key::Menu, _) => open = false,
            (Key::Back, _) => open = panel.back(),
            (Key::Left, Some(at)) => panel.strip = Some(at.saturating_sub(1)),
            (Key::Right, Some(at)) => panel.strip = Some((at + 1).min(offered.saturating_sub(1))),
            (Key::Down, Some(_)) => panel.strip = None,
            (Key::Ok, Some(at)) => {
                if let Some(emoji) = self.cx.party.reactions.defaults.get(at).cloned() {
                    self.party_ask(Ask::React(emoji));
                }
            }
            (Key::Up, None) => {
                if !panel.cursor.press(key) && panel.views.len() == 1 && offered > 0 {
                    panel.strip = Some(0);
                }
            }
            (Key::Down, None) => drop(panel.cursor.press(key)),
            (Key::Ok, None) => match panel.cursor.current().cloned() {
                Some(Act::Go(view)) => panel.go(view),
                Some(Act::Back) => open = panel.back(),
                Some(Act::App(what)) => {
                    // A choice made from a menu closes it.
                    if matches!(panel.views.last(), Some(View::Menu(..))) {
                        panel.back();
                    }
                    open = what != Ask::Leave;
                    self.party_ask(what);
                }
                _ => {}
            },
            _ => {}
        }
        // Leaving has closed it already.
        if open && self.cx.party.joined.is_some() {
            self.cx.party.panel = Some(panel);
        }
        true
    }

    pub(super) fn render_party(&mut self, window: &AppWindow) {
        let data = window.global::<PartyData>();
        let images = &mut self.cx.images;
        let mut picture = |url: &str| draw::ready(images, Some(Spec::new(url, 96, 96, Fit::Contain))).0;
        let party = &mut self.cx.party;
        sync(&party.bubble_rows, party.bubbles.iter().map(|(b, _)| b.clone()).collect());
        let cheers = party.cheers.iter().map(|(url, who, _)| Cheer { picture: picture(url), who: who.into() });
        sync(&party.cheer_rows, cheers.collect());
        data.set_bubbles(party.bubble_rows.clone().into());
        data.set_cheers(party.cheer_rows.clone().into());
        data.set_notice(party.notice.as_ref().map_or_else(SharedString::default, |(n, _)| n.into()));
        data.set_panel(party.panel.is_some());
        let Some(mut panel) = self.cx.party.panel.take() else { return };
        let emojis = match &self.cx.party.joined {
            Some(j) if j.room.party.reactions_enabled && panel.views.len() == 1 => {
                let reactions = &self.cx.party.reactions;
                let urls = reactions.defaults.iter().filter_map(|e| reactions.animations.get(e));
                urls.take(STRIP).cloned().collect::<Vec<_>>()
            }
            _ => Vec::new(),
        };
        let mut picture = |url: &String| draw::ready(&mut self.cx.images, Some(Spec::new(url, 96, 96, Fit::Contain))).0;
        sync_images(&self.cx.party.strip, emojis.iter().map(&mut picture).collect());
        let (heading, rows) = panel.rows(&self.cx);
        let focus = panel.cursor.current().filter(|_| panel.strip.is_none());
        let at = focus.and_then(|on| rows.iter().position(|(_, act)| act.as_ref() == Some(on)));
        let mut sheet = Sheet::new(560.0);
        let top = if emojis.is_empty() { 140.0 } else { 244.0 };
        sheet.fill(rows.into_iter().map(|(row, _)| row).collect(), at, top, &mut panel.offset);
        data.set_panel_title(heading.into());
        data.set_strip(self.cx.party.strip.clone().into());
        data.set_strip_focus(panel.strip.map_or(-1, |at| at as i32));
        data.set_sheet(self.cx.party.sheet.show(sheet));
        self.cx.party.panel = Some(panel);
    }
}

/// `sync` for pictures, which cannot be compared.
fn sync_images(model: &VecModel<Image>, now: Vec<Image>) {
    let same = slint::Model::iter(model).map(|i| i.size()).eq(now.iter().map(Image::size));
    if !same {
        model.set_vec(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_join_that_keeps_failing_is_asked_less_often() {
        let secs: Vec<u64> = [0, 1, 2, 3, 5, 99].map(|failed| retry_in(failed).as_secs()).into();
        assert_eq!(secs, [2, 2, 4, 8, 32, 32]);
    }

    #[test]
    fn a_programme_over_gives_back_the_title_that_ended() {
        let over = Live { state: Mode::Idle, serial: 3, ..Live::default() };
        let (mut ended, mut showing) = (Some(2), Some(Item::default()));
        assert_eq!(past(&over, &mut ended, &mut showing), Some(Item::default()));
        assert!(ended.is_none() && showing.is_none());
        // Played again: nothing to close, the player is given it anew.
        let again = Live { state: Mode::Playing, serial: 3, ..Live::default() };
        let (mut ended, mut showing) = (Some(2), Some(Item::default()));
        assert_eq!(past(&again, &mut ended, &mut showing), None);
        assert!(ended.is_none() && showing.is_none());
    }
}
