//! The karaoke stage over the music: the words or the graphics, the mix, and the songs to come.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use fliks_core::api::Error;
use fliks_core::focus::Key;
use fliks_core::karaoke::words::{self, Words};
use fliks_core::karaoke::{self, Mode, State, cdg};
use fliks_core::music::{self, Track};
use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, EntryPage, Page};
use crate::app::karaoke::{Change, Found};
use crate::app::music::Do;
use crate::draw::sync;
use crate::songs::{Line, SongList};
use crate::{AppWindow, KaraokeData, KaraokeText, LaneNote, Screen, SingStage, SingStep, SungRow, SungWord, Title};

/// How often the words move on.
const FRAME: Duration = Duration::from_millis(50);
/// How often the server is asked how far a preparation is.
const POLL: Duration = Duration::from_secs(2);
/// The controls leave the words alone after this long without a button.
const REST: Duration = Duration::from_secs(7);
/// Letters across before a line goes on underneath.
const ACROSS: usize = 40;
/// The lines shown: the one being sung and those after it.
const SHOWN: usize = 3;
/// What the melody lane spans, in seconds: a quarter of it is behind.
const LANE: f64 = 8.0;
/// The songs to come whose stems are asked about.
const ASKED: usize = 5;
/// The height of the panel's list.
const ROOM: f32 = 856.0;

/// A button of the stage.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Button {
    /// "Play original", while the song waits.
    Play,
    #[default]
    Guide,
    Original,
    Instrumental,
    Queue,
    Level,
    KeyDown,
    KeyUp,
}

impl Button {
    /// `KaraokeData.focus`.
    fn number(self) -> i32 {
        match self {
            Self::Original => 0,
            Self::Guide => 1,
            Self::Instrumental => 2,
            Self::Queue => 3,
            Self::Play => 4,
            Self::Level => 5,
            Self::KeyDown => 6,
            Self::KeyUp => 7,
        }
    }

    /// The upper row, as it is on screen: `mix` when the stems can be chosen, `keys` when the key can.
    fn row(held: bool, mix: bool, keys: bool) -> Vec<Self> {
        let modes = [Self::Original, Self::Guide, Self::Instrumental].into_iter().filter(|_| mix);
        let key = [Self::KeyDown, Self::KeyUp].into_iter().filter(|_| keys);
        held.then_some(Self::Play).into_iter().chain(modes).chain(key).chain([Self::Queue]).collect()
    }

    /// Where an arrow leads; a button gone from the screen gives its focus away.
    fn step(self, key: Key, held: bool, mix: bool, keys: bool) -> Self {
        let row = Self::row(held, mix, keys);
        if self == Self::Level && mix {
            return if key == Key::Up { Self::Guide } else { self };
        }
        let Some(at) = row.iter().position(|&b| b == self) else { return row[0] };
        match key {
            Key::Left => row[at.saturating_sub(1)],
            Key::Right => row[(at + 1).min(row.len() - 1)],
            Key::Down if mix => Self::Level,
            _ => self,
        }
    }
}

#[derive(Default)]
struct Panel {
    at: usize,
    /// What a search found, and its words; `None` shows what comes next.
    found: Option<(String, Vec<Track>)>,
    searching: bool,
}

#[derive(Default)]
pub struct KaraokePage {
    item: Option<i64>,
    /// The preparation as the server last said it.
    state: Option<State>,
    /// The server can change the key.
    shift: bool,
    /// Nothing will come of it, and why.
    refused: Option<SingStage>,
    /// The words are not answered yet.
    asking: bool,
    words: Option<Words>,
    /// The CD+G graphics and their last picture.
    graphics: Option<cdg::Screen>,
    picture: Image,
    button: Button,
    panel: Option<Panel>,
    /// The stems of the songs to come, as (state, percent) of `KaraokeText.ready`.
    next: HashMap<i64, (i32, i32)>,
    resting: bool,
    rest: Timer,
    frame: Timer,
    poll: Timer,
    /// The last position the player told, and when.
    told: Option<(f64, Instant)>,
    rows: Rc<VecModel<SungRow>>,
    notes: Rc<VecModel<LaneNote>>,
    songs: SongList,
}

/// Where the song is at `now`: the player tells it a few times a second only. `still`: it does not move.
fn clock(told: &mut Option<(f64, Instant)>, seconds: f64, still: bool, now: Instant) -> f64 {
    let (_, at) = *told.insert(match *told {
        Some((was, at)) if was == seconds && !still => (was, at),
        _ => (seconds, now),
    });
    seconds + now.duration_since(at).as_secs_f64().min(0.5)
}

fn readiness(state: &str, progress: Option<f64>) -> (i32, i32) {
    let percent = progress.map_or(-1, |p| p as i32);
    match state {
        "ready" => (1, percent),
        "queued" => (2, percent),
        "running" => (3, percent),
        "failed" => (4, percent),
        _ => (0, percent),
    }
}

impl KaraokePage {
    fn wake(&mut self, cx: &Cx) {
        self.resting = false;
        cx.after(&self.rest, TimerMode::SingleShot, REST, |page: &mut Self, cx| {
            let paused = cx.music.as_ref().is_some_and(|m| m.music.position().paused);
            page.resting = !paused && page.panel.is_none();
        });
    }

    fn start(&mut self, cx: &Cx) {
        self.wake(cx);
        // The words move between two ticks of the music; drawing follows each call.
        // Only the page on top is drawn: under the search the next song must still be prepared.
        cx.after(&self.frame, TimerMode::Repeated, FRAME, Self::follow_song);
        cx.after(&self.poll, TimerMode::Repeated, POLL, Self::poll);
    }

    /// Another song plays: the server makes its stems, and says its words.
    fn follow_song(&mut self, cx: &mut Cx) {
        let Some(item) = cx.song().map(|s| s.item).filter(|&item| Some(item) != self.item) else { return };
        (self.item, self.state, self.refused, self.words, self.graphics) = (Some(item), None, None, None, None);
        (self.picture, self.asking, self.told) = (Image::default(), true, None);
        self.next.clear();
        cx.spawn(
            move |c| {
                let status = karaoke::status(c).ok_or(Error::Status(404))?;
                let state = if status.ready {
                    // A refusal still leaves the stems it has.
                    karaoke::prepare(c, item).or_else(|refusal| {
                        let state = karaoke::state(c, item)?;
                        if state.has_stems() || state.cdg || state.running() { Ok(state) } else { Err(refusal) }
                    })
                } else {
                    karaoke::state(c, item)
                };
                state.map(|state| (status.pitch_shift, state))
            },
            move |page: &mut Self, cx, state| {
                if page.item != Some(item) {
                    return;
                }
                match state {
                    Ok((shift, state)) => {
                        page.shift = shift;
                        page.follow(item, state, cx);
                    }
                    Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
                    Err(e) => {
                        page.refused = Some(if matches!(e, Error::Status(429)) { SingStage::Busy } else { SingStage::Unavailable });
                        cx.cmds.push(Cmd::Karaoke(Change::Found(item, Found::Absent)));
                    }
                }
            },
        );
        self.read_words(item, cx);
    }

    fn read_words(&self, item: i64, cx: &Cx) {
        cx.spawn(
            move |c| words::of(c, item),
            move |page: &mut Self, _, words| {
                if page.item == Some(item) {
                    // A later read that fails keeps the words on screen.
                    page.words = words.ok().flatten().or(page.words.take());
                    page.asking = false;
                }
            },
        );
    }

    /// What the server says of the preparation of the song on stage.
    fn follow(&mut self, item: i64, state: State, cx: &mut Cx) {
        let had = self.state.as_ref();
        if state.cdg && had.is_none() {
            let file = state.file_id;
            cx.spawn(
                move |c| karaoke::graphics(c, file),
                move |page: &mut Self, _, data| {
                    if page.item == Some(item) {
                        page.graphics = data.ok().map(cdg::Screen::new);
                    }
                },
            );
        }
        // The words are timed after the stems are made.
        if had.is_some_and(|had| had.running() && (!state.running() || had.stage != state.stage)) {
            self.read_words(item, cx);
        }
        let stems_came = state.has_stems() && !had.is_some_and(State::has_stems);
        if stems_came {
            self.button = Button::Guide;
        }
        let found = match (state.has_stems(), state.running()) {
            (true, _) => None,
            (false, true) => Some(Found::Coming),
            (false, false) => {
                if state.state == "failed" {
                    self.refused = Some(SingStage::Failed);
                }
                Some(Found::Absent)
            }
        };
        cx.cmds.extend(found.map(|found| Cmd::Karaoke(Change::Found(item, found))));
        if stems_came {
            let file = state.file_id;
            cx.spawn(
                move |c| karaoke::stems(c, file),
                move |page: &mut Self, cx, stems| {
                    if page.item == Some(item) {
                        let found = stems.map_or(Found::Absent, Found::Ready);
                        cx.cmds.push(Cmd::Karaoke(Change::Found(item, found)));
                    }
                },
            );
        }
        self.state = Some(state);
    }

    fn poll(&mut self, cx: &mut Cx) {
        if let Some(item) = self.item.filter(|_| self.state.as_ref().is_some_and(State::running)) {
            cx.spawn(
                move |c| karaoke::state(c, item),
                move |page: &mut Self, cx, state| {
                    if let Some(state) = state.ok().filter(|_| page.item == Some(item)) {
                        page.follow(item, state, cx);
                    }
                },
            );
        }
        if self.panel.as_ref().is_some_and(|p| p.found.is_none()) {
            self.ask_next(cx);
        }
    }

    fn ask_next(&mut self, cx: &Cx) {
        let Some(playing) = &cx.music else { return };
        let queue = playing.music.queue();
        for item in queue.songs().skip(queue.at() + 1).take(ASKED).map(|s| s.item) {
            cx.spawn(
                move |c| karaoke::state(c, item),
                move |page: &mut Self, _, state| {
                    if let Ok(state) = state {
                        page.next.insert(item, readiness(&state.state, state.progress));
                    }
                },
            );
        }
    }

    fn open_panel(&mut self, cx: &Cx) {
        self.panel = Some(Panel::default());
        self.ask_next(cx);
    }

    /// Which of "Play original", the stems' mix and the key are offered.
    fn offers(&self, held: bool, pitch: i32) -> (bool, bool, bool) {
        let stems = self.state.as_ref().is_some_and(State::has_stems);
        (held, stems && pitch == 0, !held && (self.shift || pitch != 0))
    }

    /// A button in the panel.
    fn browse(&mut self, key: Key, cx: &mut Cx) {
        let Some(panel) = &mut self.panel else { return };
        let Some(playing) = &cx.music else { return };
        let queue = playing.music.queue();
        let count = panel.found.as_ref().map_or(queue.songs().len() - 1 - queue.at(), |(_, found)| found.len());
        match key {
            Key::Up => panel.at = panel.at.saturating_sub(1),
            Key::Down => panel.at = (panel.at + 1).min(count),
            Key::Back if panel.found.is_some() || panel.searching => *panel = Panel::default(),
            Key::Back | Key::Left => self.panel = None,
            Key::Ok if panel.at == 0 => cx.cmds.push(Cmd::Open(Box::new(EntryPage::new(Title::SingSearch, "")))),
            Key::Ok => match &panel.found {
                Some((_, found)) => {
                    let song = found.get(panel.at - 1).and_then(Track::song);
                    cx.cmds.extend(song.map(|song| Cmd::Karaoke(Change::Add(song))));
                }
                None => {
                    cx.cmds.push(Cmd::Music(Do::Go(queue.at() + panel.at)));
                    self.panel = None;
                }
            },
            _ => {}
        }
    }

    fn sung(&self, seconds: f64) -> Vec<SungRow> {
        let Some(words) = &self.words else { return Vec::new() };
        let line = words.line(seconds);
        let mut rows = Vec::new();
        for (rank, (index, text)) in words.lines.iter().enumerate().skip(line.unwrap_or(0)).take(SHOWN).enumerate() {
            let current = line == Some(index);
            for part in text.rows(ACROSS) {
                let words: Vec<SungWord> = text.words[part]
                    .iter()
                    .enumerate()
                    .map(|(i, w)| SungWord {
                        text: w.text.as_str().into(),
                        gap: w.gap && i > 0,
                        sung: if current { w.sung(seconds) } else { 0.0 },
                    })
                    .collect();
                // Before the first line nothing is being sung yet.
                let rank = rank as i32 + i32::from(line.is_none());
                rows.push(SungRow { words: Rc::new(VecModel::from(words)).into(), side: i32::from(text.side), rank });
            }
        }
        rows
    }

    fn lane(&self, seconds: f64, pitch: i32) -> Vec<LaneNote> {
        let from = seconds - LANE / 4.0;
        let notes = self.words.iter().flat_map(|w| &w.notes);
        notes
            .filter(|n| n.end > from && n.start < from + LANE)
            .map(|n| LaneNote {
                x: ((n.start - from) / LANE) as f32,
                width: ((n.end - n.start) / LANE) as f32,
                y: 1.0 - (n.fold + pitch as f32).rem_euclid(12.0) / 12.0,
                golden: n.golden,
                side: i32::from(n.side),
                now: n.start <= seconds && n.end >= seconds,
            })
            .collect()
    }

    fn stage(&self, held: bool) -> SingStage {
        let coming = self.state.as_ref().is_some_and(|s| s.running() && !s.has_stems());
        if self.graphics.is_some() {
            SingStage::Picture
        } else if coming && (held || self.words.is_none()) {
            SingStage::Preparing
        } else if self.words.is_some() {
            SingStage::Words
        } else if let Some(refused) = self.refused {
            refused
        } else if self.asking || self.state.is_none() {
            SingStage::Loading
        } else {
            SingStage::NoWords
        }
    }

    fn rows_of_songs(&mut self, cx: &mut Cx, window: &AppWindow) {
        let Some(panel) = &mut self.panel else { return };
        let Some(playing) = &cx.music else { return };
        let queue = playing.music.queue();
        let first = queue.at() + 1;
        let found = panel.found.as_ref().map(|(_, found)| found);
        let count = found.map_or(queue.songs().len() - first, Vec::len);
        panel.at = panel.at.min(count);
        let text = window.global::<KaraokeText>();
        let said = |(state, percent): (i32, i32)| -> SharedString { text.invoke_ready(state, percent) };
        // The album's place says how ready a song is.
        let says: Vec<SharedString> = (0..count)
            .map(|i| match found {
                Some(found) => found[i].karaoke.as_ref().map_or_else(SharedString::new, |k| said(readiness(&k.state, k.progress))),
                None => queue.songs().nth(first + i).and_then(|s| self.next.get(&s.item)).map_or_else(SharedString::new, |&r| said(r)),
            })
            .collect();
        let line = |i: usize| match found {
            Some(found) => {
                let t = &found[i];
                Line {
                    item: t.item_id,
                    title: &t.title,
                    by: music::by(&t.artists),
                    album: &says[i],
                    cover: t.poster_url.as_deref(),
                    seconds: t.duration_seconds.unwrap_or(0.0),
                    ..Line::default()
                }
            }
            None => queue.songs().nth(first + i).map_or_else(Line::default, |s| Line { album: &says[i], ..Line::from(s) }),
        };
        let at = panel.at.checked_sub(1);
        self.songs.draw(&mut cx.images, count, line, &[], (at.unwrap_or(0), at.is_some() && cx.focused), ROOM, true, None);
    }
}

impl Page for KaraokePage {
    fn screen(&self) -> Screen {
        Screen::Karaoke
    }

    fn load(&mut self, cx: &mut Cx) {
        self.start(cx);
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.wake(cx);
    }

    fn entered(&mut self, text: String, cx: &mut Cx) {
        self.panel = Some(Panel { searching: true, ..Panel::default() });
        let searched = text.clone();
        cx.spawn(
            move |c| music::search(c, &searched),
            move |page: &mut Self, cx, found| {
                let Some(panel) = page.panel.as_mut().filter(|p| p.searching) else { return };
                match found {
                    Ok(found) => {
                        let tracks: Vec<Track> = found.tracks.into_iter().filter(|t| t.song().is_some()).collect();
                        *panel = Panel { at: usize::from(!tracks.is_empty()), found: Some((text, tracks)), searching: false };
                    }
                    Err(_) => {
                        *panel = Panel::default();
                        cx.cmds.push(Cmd::ActionFailed);
                    }
                }
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let rested = self.resting;
        self.wake(cx);
        let Some(playing) = &cx.music else { return cx.cmds.push(Cmd::Back) };
        let (held, mix, keys) = self.offers(playing.karaoke.held(), playing.music.pitch());
        match key {
            Key::PlayPause => cx.cmds.push(Cmd::Music(Do::Toggle)),
            Key::Rewind => cx.cmds.push(Cmd::Music(Do::Previous)),
            Key::Forward => cx.cmds.push(Cmd::Music(Do::Next)),
            _ if self.panel.is_some() => self.browse(key, cx),
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Menu => self.open_panel(cx),
            // What had focus was hidden: OK pauses, an arrow only shows it again.
            Key::Ok if rested => cx.cmds.push(Cmd::Music(Do::Toggle)),
            _ if rested => {}
            Key::Ok => match self.button {
                Button::Play => cx.cmds.push(Cmd::Music(Do::Toggle)),
                Button::Original => cx.cmds.push(Cmd::Karaoke(Change::Mode(Mode::Original))),
                Button::Guide => cx.cmds.push(Cmd::Karaoke(Change::Mode(Mode::Guide))),
                Button::Instrumental => cx.cmds.push(Cmd::Karaoke(Change::Mode(Mode::Instrumental))),
                Button::Queue => self.open_panel(cx),
                Button::Level => cx.cmds.push(Cmd::Music(Do::Toggle)),
                Button::KeyDown => cx.cmds.push(Cmd::Karaoke(Change::Key(-1))),
                Button::KeyUp => cx.cmds.push(Cmd::Karaoke(Change::Key(1))),
            },
            Key::Left | Key::Right if self.button == Button::Level && mix => {
                cx.cmds.push(Cmd::Karaoke(Change::Step(key == Key::Right)));
            }
            _ => self.button = self.button.step(key, held, mix, keys),
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        self.follow_song(cx);
        let Some(playing) = &cx.music else { return };
        let (karaoke, now) = (&playing.karaoke, playing.music.position());
        let (mix, held, pitch) = (karaoke.mix, karaoke.held(), playing.music.pitch());
        let stems = self.state.as_ref().is_some_and(State::has_stems);
        let (_, mixable, keys) = self.offers(held, pitch);
        if held && self.state.as_ref().is_some_and(|s| !s.has_stems()) && self.button != Button::Queue {
            self.button = Button::Play;
        } else if !Button::row(held, mixable, keys).contains(&self.button) && !(mixable && self.button == Button::Level) {
            self.button = if mixable { Button::Guide } else { Button::Queue };
        }
        let still = now.paused || playing.music.waiting();
        let seconds = clock(&mut self.told, now.seconds, still, Instant::now());
        let data = window.global::<KaraokeData>();
        data.set_stage(self.stage(held));
        let running = self.state.as_ref().filter(|s| s.running() && !s.has_stems());
        data.set_preparing(running.is_some());
        data.set_progress(running.and_then(|s| s.progress).map_or(-1.0, |p| (p / 100.0).clamp(0.0, 1.0) as f32));
        data.set_step(match running.and_then(|s| s.stage.as_deref()) {
            Some("separate") => SingStep::Separate,
            Some("align") => SingStep::Align,
            Some("melody") => SingStep::Melody,
            _ => SingStep::Queued,
        });
        if let Some(graphics) = &mut self.graphics
            && (graphics.seek(seconds) || self.picture.size().width == 0)
        {
            let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(cdg::WIDTH as u32, cdg::HEIGHT as u32);
            graphics.rgba(picture.make_mut_bytes());
            self.picture = Image::from_rgba8(picture);
        }
        data.set_picture(self.picture.clone());
        lay(&self.rows, self.sung(seconds));
        data.set_rows(self.rows.clone().into());
        sync(&self.notes, self.lane(seconds, pitch));
        data.set_notes(self.notes.clone().into());
        data.set_stems(stems);
        data.set_keys(keys);
        data.set_key(pitch);
        // Moved to another key, the original is what plays.
        data.set_mode(match if pitch == 0 { mix.mode } else { Mode::Original } {
            Mode::Original => 0,
            Mode::Guide => 1,
            Mode::Instrumental => 2,
        });
        data.set_level(mix.voice());
        data.set_held(held);
        let focused = cx.focused && !self.resting && self.panel.is_none();
        data.set_focus(if focused { self.button.number() } else { -1 });
        data.set_resting(self.resting);
        self.rows_of_songs(cx, window);
        let panel = self.panel.as_ref();
        data.set_panel(panel.is_some());
        data.set_panel_focus(panel.filter(|_| cx.focused).map_or(-1, |p| p.at as i32));
        data.set_searching(panel.is_some_and(|p| p.searching));
        data.set_searched(panel.and_then(|p| p.found.as_ref()).map_or_else(SharedString::new, |(text, _)| text.as_str().into()));
        let waiting = playing_after(cx);
        data.set_count(panel.and_then(|p| p.found.as_ref()).map_or(waiting, |(_, found)| found.len()) as i32);
        data.set_songs(self.songs.songs.clone().into());
        data.set_scroll(self.songs.scroll);
    }
}

fn playing_after(cx: &Cx) -> usize {
    cx.music.as_ref().map_or(0, |m| m.music.queue().songs().len() - 1 - m.music.queue().at())
}

/// Only the word being filled changes: the others keep their items on screen.
fn lay(on: &VecModel<SungRow>, rows: Vec<SungRow>) {
    let count = rows.len();
    for (i, row) in rows.into_iter().enumerate() {
        match on.row_data(i) {
            Some(old) if (old.side, old.rank, old.words.row_count()) == (row.side, row.rank, row.words.row_count()) => {
                for (w, word) in row.words.iter().enumerate() {
                    if old.words.row_data(w).as_ref() != Some(&word) {
                        old.words.set_row_data(w, word);
                    }
                }
            }
            Some(_) => on.set_row_data(i, row),
            None => on.push(row),
        }
    }
    while on.row_count() > count {
        on.remove(on.row_count() - 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_focus_moves_over_the_buttons_shown() {
        use Button::*;
        let go = |from: Button, key, held, mix| from.step(key, held, mix, false);
        assert_eq!([Key::Left, Key::Right, Key::Down].map(|k| go(Guide, k, false, true)), [Original, Instrumental, Level]);
        assert_eq!((go(Original, Key::Left, false, true), go(Queue, Key::Right, false, true)), (Original, Queue));
        assert_eq!(go(Level, Key::Up, false, true), Guide);
        assert_eq!((go(Queue, Key::Down, false, false), go(Queue, Key::Left, false, false)), (Queue, Queue), "no stems");
        assert_eq!((go(Play, Key::Right, true, false), go(Queue, Key::Left, true, false)), (Queue, Play));
        assert_eq!(go(Level, Key::Left, false, false), Queue, "the level went with the stems");
        assert_eq!(Instrumental.step(Key::Right, false, true, true), KeyDown);
        assert_eq!([Key::Right, Key::Left, Key::Down].map(|k| KeyUp.step(k, false, false, true)), [Queue, KeyDown, KeyUp]);
    }

    #[test]
    fn the_words_do_not_jump_ahead_after_a_pause() {
        let (start, mut told) = (Instant::now(), None);
        let at = |seconds| start + Duration::from_secs_f64(seconds);
        assert_eq!(clock(&mut told, 10.0, false, at(0.0)), 10.0);
        assert_eq!(clock(&mut told, 10.0, false, at(0.25)), 10.25);
        assert_eq!(clock(&mut told, 10.0, true, at(5.0)), 10.0);
        assert_eq!(clock(&mut told, 10.0, false, at(5.25)), 10.25);
    }
}
