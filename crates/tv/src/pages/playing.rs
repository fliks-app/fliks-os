use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use fliks_core::focus::Key;
use fliks_core::karaoke;
use fliks_core::models::Likes;
use fliks_core::music;
use fliks_core::music::lyrics::{self, Lyrics};
use fliks_core::music::queue::Repeat;
use fliks_core::spoken::{self, Sleep};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, KaraokePage, Page};
use crate::app::music::Do;
use crate::draw::{self, sync};
use crate::images::Spec;
use crate::songs::{Line, SongList};
use crate::{AppWindow, Card, PlayingData, Screen};

/// The height of what comes next.
const ROOM: f32 = 828.0;
/// The page keeps only the song and its words after this long without a button.
const REST: Duration = Duration::from_secs(7);
/// How far left and right go on the progress bar, in seconds.
const STEP: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zone {
    Controls,
    Bar,
    Tabs,
    /// The words when they do not follow the song: they are scrolled by hand.
    Words,
    Next,
}

pub struct PlayingPage {
    cover: Option<String>,
    /// The song on screen, for which the words and the like were asked, and whether it is spoken.
    item: Option<(i64, bool)>,
    lyrics: Option<Lyrics>,
    /// The words were asked and not answered: there may still be a tab for them.
    asking: bool,
    /// Where Up goes back to from the list when there are no tabs.
    from: Zone,
    /// The line in the middle of words that do not follow the song.
    line: usize,
    liked: bool,
    /// Whether the song can be sung.
    sing: bool,
    zone: Zone,
    button: usize,
    /// The words are preferred to what comes next, when there are some.
    words: bool,
    at: usize,
    resting: bool,
    /// Asks whether to stop the music, in place of the buttons.
    stopping: bool,
    rest: Timer,
    next: SongList,
    lines: Rc<VecModel<SharedString>>,
    /// The words `lines` holds.
    near: Range<usize>,
    visit: Rc<VecModel<i32>>,
}

impl PlayingPage {
    pub fn new(cover: Option<String>) -> Self {
        Self {
            cover,
            item: None,
            lyrics: None,
            asking: false,
            from: Zone::Controls,
            line: 0,
            liked: false,
            sing: false,
            zone: Zone::Controls,
            button: 2,
            words: true,
            at: 0,
            resting: false,
            stopping: false,
            rest: Timer::default(),
            next: SongList::default(),
            lines: Rc::default(),
            near: 0..0,
            visit: Rc::default(),
        }
    }

    fn last_button(&self, spoken: bool) -> usize {
        if spoken || self.sing { 6 } else { 5 }
    }

    fn shows_words(&self) -> bool {
        self.words && self.lyrics.is_some()
    }

    fn wake(&mut self, cx: &Cx) {
        self.resting = false;
        cx.after(&self.rest, TimerMode::SingleShot, REST, |page: &mut Self, cx| {
            let paused = cx.music.as_ref().is_some_and(|m| m.music.position().paused);
            page.resting = !paused && !page.stopping && matches!(page.zone, Zone::Controls | Zone::Bar | Zone::Tabs);
        });
    }

    fn control(&mut self, cx: &mut Cx) {
        // An episode or a book has its own controls.
        let spoken = cx.song().is_some_and(|s| s.spoken);
        let act = match self.button {
            0 if spoken => Do::Speed,
            1 if spoken => Do::Previous,
            2 if spoken => Do::Jump(-spoken::BACK),
            3 if spoken => Do::Toggle,
            4 if spoken => Do::Jump(spoken::FORWARD),
            5 if spoken => Do::Next,
            _ if spoken => Do::Sleep,
            0 => Do::Shuffle,
            1 => Do::Previous,
            2 => Do::Toggle,
            3 => Do::Next,
            4 => Do::Repeat,
            5 => return self.like(cx),
            _ => return cx.cmds.push(Cmd::Open(Box::new(KaraokePage::default()))),
        };
        cx.cmds.push(Cmd::Music(act));
    }

    fn like(&mut self, cx: &mut Cx) {
        let Some(song) = cx.song().cloned() else { return };
        let (shown, on) = (Some((song.item, song.spoken)), !self.liked);
        cx.spawn(
            move |c| music::like(c, &song, on),
            move |page: &mut Self, cx, done| match done {
                Ok(()) if page.item == shown => page.liked = on,
                Ok(()) => {}
                Err(_) => cx.cmds.push(Cmd::ActionFailed),
            },
        );
    }

    /// Another song plays: its words and whether it is liked.
    fn changed(&mut self, cx: &Cx) {
        let Some(song) = cx.song() else { return };
        let (item, album, spoken) = (song.item, song.album, song.spoken);
        // The focus starts on Play.
        if self.item.is_none_or(|(_, was)| was != spoken) {
            self.button = if spoken { 3 } else { 2 };
        }
        let shown = Some((item, spoken));
        self.item = shown;
        self.cover.clone_from(&song.cover);
        (self.lyrics, self.liked, self.line, self.at) = (None, false, 0, 0);
        self.asking = !spoken;
        sync(&self.visit, Vec::new());
        self.visit.set_vec(vec![item as i32]);
        // No words, heart or singing for an episode or a book.
        if spoken {
            self.sing = false;
            return;
        }
        // The button keeps its place until the answer for this song is there.
        cx.spawn(
            move |c| Ok(karaoke::offered(c, item)),
            move |page: &mut Self, _, offered| {
                if page.item == shown {
                    page.sing = offered.unwrap_or(false);
                    page.button = page.button.min(page.last_button(false));
                }
            },
        );
        cx.spawn(
            move |c| lyrics::of(c, item),
            move |page: &mut Self, _, found| {
                if page.item == shown {
                    page.lyrics = found.ok().flatten();
                    page.asking = false;
                    page.near = 0..0;
                }
            },
        );
        cx.spawn(
            move |c| c.get::<Likes>(&format!("/api/likes/state/{album}")),
            move |page: &mut Self, _, found| {
                if page.item == shown {
                    page.liked = found.is_ok_and(|likes| likes.items.contains(&item));
                }
            },
        );
    }

    fn show_words(&mut self, line: usize) {
        let Some(lyrics) = &self.lyrics else { return };
        let near = around(&self.near, line, lyrics.lines.len());
        let words = |range: Range<usize>| lyrics.lines[range].iter().map(SharedString::from).collect::<Vec<_>>();
        if near.start != self.near.start || self.near.is_empty() {
            self.lines.set_vec(words(near.clone()));
        } else {
            self.lines.extend(words(self.near.end..near.end));
        }
        self.near = near;
    }

    /// The list stays when the next song has words: they would cover the focus.
    fn enter_list(&mut self, from: Zone) -> Zone {
        (self.from, self.words) = (from, false);
        Zone::Next
    }

    /// Takes the focus off what has left the page.
    fn settle(&mut self, waiting: usize) {
        let tabs = self.lyrics.is_some();
        if self.zone == Zone::Next && waiting == 0 || self.zone == Zone::Words && !tabs {
            self.zone = Zone::Tabs;
        }
        if self.zone == Zone::Tabs && !tabs && !self.asking {
            self.zone = if waiting > 0 { self.enter_list(Zone::Controls) } else { Zone::Controls };
        }
    }

    fn move_to(&mut self, key: Key, waiting: usize, spoken: bool) {
        let untimed = self.lyrics.as_ref().is_some_and(|l| !l.timed());
        let last = self.lyrics.as_ref().map_or(0, |l| l.lines.len().saturating_sub(1));
        // A lone "Up next" is a title, not a tab.
        let tabs = self.lyrics.is_some();
        self.zone = match (self.zone, key) {
            (Zone::Controls, Key::Left) => {
                self.button = self.button.saturating_sub(1);
                Zone::Controls
            }
            (Zone::Controls, Key::Right) if self.button < self.last_button(spoken) => {
                self.button += 1;
                Zone::Controls
            }
            (Zone::Controls, Key::Right) | (Zone::Bar, Key::Up) if tabs => Zone::Tabs,
            (from @ Zone::Controls, Key::Right) | (from @ Zone::Bar, Key::Up) if waiting > 0 => self.enter_list(from),
            (Zone::Controls, Key::Up) => Zone::Bar,
            (Zone::Bar, Key::Down) | (Zone::Words | Zone::Next, Key::Left) => Zone::Controls,
            (Zone::Tabs, Key::Left) if self.lyrics.is_some() && !self.words => {
                self.words = true;
                Zone::Tabs
            }
            (Zone::Tabs, Key::Left) => Zone::Controls,
            (Zone::Tabs, Key::Right) if self.shows_words() => {
                self.words = false;
                Zone::Tabs
            }
            (Zone::Tabs, Key::Down) if self.shows_words() && untimed => Zone::Words,
            (Zone::Tabs, Key::Down) if !self.shows_words() && waiting > 0 => self.enter_list(Zone::Controls),
            (Zone::Words, Key::Up) if self.line == 0 => Zone::Tabs,
            (Zone::Next, Key::Up) if self.at == 0 => {
                if tabs {
                    Zone::Tabs
                } else {
                    self.from
                }
            }
            (Zone::Words, Key::Up | Key::Down) => {
                self.line = if key == Key::Up { self.line - 1 } else { (self.line + 1).min(last) };
                Zone::Words
            }
            (Zone::Next, Key::Up | Key::Down) => {
                self.at = if key == Key::Up { self.at - 1 } else { (self.at + 1).min(waiting.saturating_sub(1)) };
                Zone::Next
            }
            (zone, _) => zone,
        };
    }
}

/// The lines laid out around `line`, those on screen and a few more. Going down only adds some, so nothing moves.
fn around(near: &Range<usize>, line: usize, count: usize) -> Range<usize> {
    const ABOVE: usize = 5;
    const BELOW: usize = 10;
    let start =
        if near.contains(&line) && (near.start == 0 || line >= near.start + ABOVE) { near.start } else { line.saturating_sub(ABOVE) };
    let end = (line + BELOW).min(count);
    start..if start == near.start { end.max(near.end) } else { end }
}

impl Page for PlayingPage {
    fn screen(&self) -> Screen {
        Screen::Playing
    }

    fn load(&mut self, cx: &mut Cx) {
        self.wake(cx);
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.wake(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let rested = self.resting;
        self.wake(cx);
        let Some(playing) = &cx.music else { return cx.cmds.push(Cmd::Back) };
        let (queue, now) = (playing.music.queue(), playing.music.position());
        let chapter = playing.music.chapters().get(self.at).map(|c| c.start_seconds);
        let spoken = queue.song().spoken;
        let waiting = if spoken { playing.music.chapters().len() } else { queue.songs().len() - 1 - queue.at() };
        if key == Key::Menu {
            self.stopping = !self.stopping;
            return;
        }
        // Any other button takes the question away; the arrows and Back do only that.
        let asked = std::mem::take(&mut self.stopping);
        let act = match key {
            Key::Ok if asked => Do::Stop,
            Key::Back | Key::Up | Key::Down | Key::Left | Key::Right if asked => return,
            Key::Back => return cx.cmds.push(Cmd::Back),
            Key::PlayPause => Do::Toggle,
            Key::Rewind if spoken => Do::Jump(-spoken::BACK),
            Key::Forward if spoken => Do::Jump(spoken::FORWARD),
            Key::Rewind => Do::Previous,
            Key::Forward => Do::Next,
            // What had focus was hidden: OK pauses, the first arrow only shows it again.
            Key::Ok if rested => Do::Toggle,
            _ if rested => return,
            Key::Ok if self.zone == Zone::Next && spoken => match chapter {
                Some(start) => Do::Seek(start),
                None => return,
            },
            Key::Ok if self.zone == Zone::Next => Do::Go(queue.at() + 1 + self.at),
            Key::Ok if self.zone == Zone::Controls => return self.control(cx),
            Key::Ok if self.zone == Zone::Bar => Do::Toggle,
            Key::Left if self.zone == Zone::Bar && spoken => Do::Jump(-spoken::BACK),
            Key::Right if self.zone == Zone::Bar && spoken => Do::Jump(spoken::FORWARD),
            Key::Left if self.zone == Zone::Bar => Do::Seek(now.seconds - STEP),
            Key::Right if self.zone == Zone::Bar => Do::Seek((now.seconds + STEP).min(now.duration - 1.0)),
            _ => return self.move_to(key, waiting, spoken),
        };
        cx.cmds.push(Cmd::Music(act));
    }

    fn picture(&self, _size: (f32, f32)) -> Option<Spec> {
        self.cover.as_deref().map(draw::glow)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        if cx.song().is_some_and(|s| Some((s.item, s.spoken)) != self.item) {
            self.changed(cx);
        }
        // The page is on its way out.
        let Some(playing) = &cx.music else { return };
        let (music, queue) = (&playing.music, playing.music.queue());
        let (song, now) = (music.song(), music.position());
        let chapters = music.chapters();
        let chapter = spoken::chapter_at(chapters, now.seconds);
        let spoken = song.spoken;
        let waiting = if spoken { chapters.len() } else { queue.songs().len() - 1 - queue.at() };
        // The list of chapters follows the book until it is browsed.
        if spoken && self.zone != Zone::Next {
            self.at = chapter.unwrap_or(0);
        }
        self.at = self.at.min(waiting.saturating_sub(1));
        self.settle(waiting);
        let data = window.global::<PlayingData>();
        let (image, loaded) = draw::ready(&mut cx.images, song.cover.as_deref().map(|url| draw::cover(url, 580, 18)));
        data.set_cover(Card { title: song.album_title.as_str().into(), image, loaded, ..Card::default() });
        data.set_visit(self.visit.clone().into());
        data.set_waiting(music.waiting());
        data.set_progress(if now.duration > 0.0 { (now.seconds / now.duration).clamp(0.0, 1.0) as f32 } else { 0.0 });
        data.set_elapsed(draw::time(now.seconds).into());
        data.set_left(format!("−{}", draw::time(now.duration - now.seconds.floor())).into());
        data.set_shuffled(queue.shuffled());
        data.set_repeat(match queue.repeat {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        });
        data.set_liked(self.liked);
        data.set_sing(self.sing);
        let words = self.shows_words();
        let has = |zone| cx.focused && !self.resting && !self.stopping && self.zone == zone;
        data.set_button(if has(Zone::Controls) { self.button as i32 } else { -1 });
        data.set_bar_focused(has(Zone::Bar));
        data.set_tab_focus(if has(Zone::Tabs) && self.lyrics.is_some() { i32::from(!words) } else { -1 });
        data.set_view(i32::from(!words));
        data.set_has_lyrics(self.lyrics.is_some());
        let timed = self.lyrics.as_ref().is_some_and(Lyrics::timed);
        let line = self.lyrics.as_ref().filter(|_| timed).map(|l| l.line(now.seconds).map_or(-1, |i| i as i32));
        data.set_timed(timed);
        let line = line.unwrap_or(self.line as i32);
        self.show_words(line.max(0) as usize);
        data.set_line(line - self.near.start as i32);
        data.set_lyrics(self.lines.clone().into());
        data.set_next_count(waiting as i32);
        data.set_spoken(spoken);
        data.set_speed(format!("{}×", music.rate()).into());
        data.set_sleep(match music.sleep() {
            None => -1,
            Some(Sleep::Chapter) => 0,
            Some(Sleep::Minutes(m)) => m as i32,
        });
        data.set_resting(self.resting);
        data.set_stopping(self.stopping);
        let first = queue.at() + 1;
        let line = |i: usize| match spoken {
            true => Line::chapter(i, &chapters[i]),
            false => queue.songs().nth(first + i).map_or_else(Line::default, Line::from),
        };
        let focus = (self.at, self.zone == Zone::Next && cx.focused);
        let heard = chapter.filter(|_| spoken).map(|i| i as i64);
        self.next.draw(&mut cx.images, waiting, line, &[], focus, ROOM, !spoken, heard);
        data.set_next(self.next.songs.clone().into());
        data.set_scroll(self.next.scroll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_words_near_the_line_are_laid_out() {
        assert_eq!(around(&(0..0), 0, 60), 0..10);
        assert_eq!(around(&(0..10), 7, 60), 0..17, "the ones above stay");
        assert_eq!(around(&(0..17), 40, 60), 35..50);
        assert_eq!(around(&(35..50), 38, 60), 33..48);
        assert_eq!(around(&(35..50), 58, 60), 53..60);
        assert_eq!(around(&(0..3), 2, 3), 0..3);
        assert!(around(&(0..0), 0, 0).is_empty());
    }

    fn without_words() -> PlayingPage {
        let mut page = PlayingPage::new(None);
        page.button = 5;
        page
    }

    #[test]
    fn a_book_has_a_button_more_and_its_chapters_beside_the_last() {
        let mut page = PlayingPage::new(None);
        page.button = 5;
        page.move_to(Key::Right, 3, true);
        assert_eq!((page.button, page.zone), (6, Zone::Controls));
        page.move_to(Key::Right, 3, true);
        assert_eq!(page.zone, Zone::Next);
    }

    #[test]
    fn the_sing_button_is_one_more_on_the_way_to_the_list() {
        let mut page = without_words();
        page.sing = true;
        page.move_to(Key::Right, 3, false);
        assert_eq!((page.zone, page.button), (Zone::Controls, 6));
        page.move_to(Key::Right, 3, false);
        assert_eq!(page.zone, Zone::Next);
    }

    #[test]
    fn a_lone_tab_is_passed_over_to_the_list() {
        for (zone, key) in [(Zone::Controls, Key::Right), (Zone::Bar, Key::Up)] {
            let mut page = without_words();
            page.zone = zone;
            page.move_to(key, 3, false);
            assert_eq!(page.zone, Zone::Next);
        }
    }

    #[test]
    fn up_from_the_first_song_goes_back_where_the_focus_came_from() {
        for (zone, key) in [(Zone::Controls, Key::Right), (Zone::Bar, Key::Up)] {
            let mut page = without_words();
            page.zone = zone;
            for key in [key, Key::Down, Key::Up, Key::Up] {
                page.move_to(key, 3, false);
            }
            assert_eq!(page.zone, zone);
        }
    }

    #[test]
    fn an_empty_list_takes_no_focus() {
        for (zone, key) in [(Zone::Controls, Key::Right), (Zone::Bar, Key::Up)] {
            let mut page = without_words();
            page.zone = zone;
            page.move_to(key, 0, false);
            assert_eq!(page.zone, zone);
        }
    }

    #[test]
    fn the_focus_leaves_tabs_once_the_words_are_known_to_be_gone() {
        for (waiting, there) in [(3, Zone::Next), (0, Zone::Controls)] {
            let mut page = without_words();
            (page.zone, page.asking) = (Zone::Tabs, true);
            page.settle(waiting);
            assert_eq!(page.zone, Zone::Tabs, "the next song may have some");
            page.asking = false;
            page.settle(waiting);
            assert_eq!(page.zone, there);
            page.lyrics = Some(Lyrics::default());
            assert_eq!(page.shows_words(), there != Zone::Next, "words never cover the focused list");
        }
    }

    #[test]
    fn what_comes_next_keeps_the_focus_when_the_next_song_has_words() {
        let mut page = PlayingPage::new(None);
        page.zone = Zone::Tabs;
        page.move_to(Key::Down, 3, false);
        page.lyrics = Some(Lyrics::default());
        assert!(page.zone == Zone::Next && !page.shows_words());
    }
}
