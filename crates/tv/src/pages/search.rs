use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::{Client, Result, VIDEOS, encode};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::keyboard::{Event, Keyboard};
use fliks_core::models::{Kind, Media, Page as Paged};
use fliks_core::music::queue::{Queue, Song};
use fliks_core::music::{self, Artist, Track};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::artist::ArtistPage;
use super::{Cmd, Cx, Page, Section, title};
use crate::covers::{CoverShelf, Thing};
use crate::draw::{self, sync};
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, CoverKind, Found, Screen, SearchData, SearchRow};

/// Where the first row of results is, and where the others go when they have focus.
const RESULTS: f32 = 548.0;
/// A heading, what is under the focused poster, the space before the next row.
const HEAD: f32 = 60.0;
const CAPTION: f32 = 130.0;
const SPACE: f32 = 44.0;

#[derive(Default)]
struct Results {
    titles: Vec<Media>,
    artists: Vec<Artist>,
    albums: Vec<Media>,
    songs: Vec<Song>,
}

impl Results {
    /// The rows that have something, and how many.
    fn rows(&self) -> Vec<(Found, usize)> {
        let all = [
            (Found::Titles, self.titles.len()),
            (Found::Artists, self.artists.len()),
            (Found::Albums, self.albums.len()),
            (Found::Songs, self.songs.len()),
        ];
        all.into_iter().filter(|(_, count)| *count > 0).collect()
    }
}

fn find(c: &Client, text: &str, with_music: bool) -> Result<Results> {
    let videos = c.get_of::<Paged<Media>>(VIDEOS, &format!("/api/media?q={}&page=1&limit=20", encode(text)))?.data;
    let found = if with_music { music::search(c, text)? } else { music::Found::default() };
    Ok(Results {
        titles: videos,
        artists: found.artists,
        albums: found.albums,
        songs: found.tracks.iter().filter_map(Track::song).collect(),
    })
}

pub struct SearchPage {
    keyboard: Keyboard,
    results: Results,
    focus: Focus,
    in_results: bool,
    follow: Follow,
    shelf: Shelf,
    /// For the artists, the albums and the songs.
    covers: [CoverShelf; 3],
    rows: Rc<VecModel<SearchRow>>,
    /// The query the results answer.
    answered: String,
    typing: Timer,
    chars: Rc<VecModel<SharedString>>,
}

impl SearchPage {
    pub fn new() -> Self {
        Self {
            keyboard: Keyboard::new("", 0, false),
            results: Results::default(),
            focus: Focus::new(&[0], Vertical::Remember),
            in_results: false,
            follow: Follow::default(),
            shelf: Shelf::default(),
            covers: Default::default(),
            rows: Rc::default(),
            answered: String::new(),
            typing: Timer::default(),
            chars: Rc::default(),
        }
    }

    fn set(&mut self, results: Results, answered: String) {
        self.results = results;
        self.answered = answered;
        let counts: Vec<usize> = self.results.rows().iter().map(|r| r.1).collect();
        self.in_results &= !counts.is_empty();
        self.focus = Focus::new(if counts.is_empty() { &[0] } else { &counts }, Vertical::Remember);
    }

    fn search(&mut self, cx: &mut Cx) {
        let query = self.keyboard.text.clone();
        if query.trim().is_empty() {
            return self.set(Results::default(), String::new());
        }
        let text = query.trim().to_owned();
        let with_music = cx.libraries.iter().any(|l| l.media_types.contains(&Kind::Album));
        cx.fetch(
            move |c| find(c, &text, with_music),
            move |page: &mut Self, _, found| {
                // An answer to an older text is stale.
                if page.keyboard.text == query {
                    page.set(found, query);
                }
            },
        );
    }

    /// Back to the letters, from where Down enters the first row; `false` when already there.
    fn leave_results(&mut self) -> bool {
        let left = std::mem::take(&mut self.in_results);
        if left {
            self.focus.set(0, self.focus.col_of(0));
        }
        left
    }

    fn open(&self, cx: &mut Cx) {
        let (rows, col, found) = (self.results.rows(), self.focus.col(), &self.results);
        let Some(&(row, _)) = rows.get(self.focus.row()) else { return };
        cx.cmds.push(match row {
            Found::Titles => Cmd::Open(title(found.titles[col].clone())),
            Found::Artists => Cmd::Open(Box::new(ArtistPage::new(found.artists[col].clone()))),
            Found::Albums => Cmd::Open(title(found.albums[col].clone())),
            Found::Songs => Cmd::Listen(Queue::new(found.songs.clone(), col)),
        });
    }
}

impl Page for SearchPage {
    fn screen(&self) -> Screen {
        Screen::Search
    }

    fn section(&self) -> Option<Section> {
        Some(Section::Search)
    }

    fn load(&mut self, cx: &mut Cx) {
        self.search(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back if self.leave_results() => {}
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Up if !self.in_results && self.keyboard.row() == 0 => cx.cmds.push(Cmd::OpenBar),
            _ if !self.in_results => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
            Key::Ok => self.open(cx),
            Key::Up if self.focus.row() == 0 => self.in_results = false,
            _ => {
                if self.focus.press(key) {
                    self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
                }
            }
        }
    }

    fn at_top(&self) -> bool {
        !self.in_results || self.focus.row() == 0
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<SearchData>();
        draw::keyboard(window, &self.chars, &self.keyboard, !self.in_results && cx.focused);
        let size = cx.size();
        let now = cx.song().map(|s| s.item);
        let high = cx.high();
        let (mut y, mut raised, mut rows) = (RESULTS, 0.0, Vec::new());
        for (r, (found, _)) in self.results.rows().into_iter().enumerate() {
            let here = self.in_results && self.focus.row() == r;
            let (at, focused) = (self.focus.col_of(r), here && cx.focused);
            let images = &mut cx.images;
            let mut row = SearchRow {
                found,
                y,
                dim: self.in_results && !here,
                gone: self.in_results && r < self.focus.row(),
                ..SearchRow::default()
            };
            if here && r > 0 {
                raised = y - high;
            }
            let [artists, albums, songs] = &mut self.covers;
            let (shelf, height) = match found {
                Found::Titles => {
                    let items = self.results.titles.iter().map(|media| Shown { media, resume: None });
                    self.shelf.draw(images, items, at, focused.then_some(&self.follow), true, size);
                    row.cards = self.shelf.cards.clone().into();
                    row.scroll = self.shelf.scroll;
                    row.caption = self.shelf.caption.clone();
                    rows.push(row);
                    y += HEAD + 300.0 + SPACE + if here { CAPTION } else { 0.0 };
                    continue;
                }
                Found::Artists => {
                    artists.draw(images, CoverKind::Round, self.results.artists.iter().map(Thing::from), at, focused, size.0);
                    (artists, 10.0 + 200.0 + 48.0)
                }
                Found::Albums => {
                    albums.draw(images, CoverKind::Cover, self.results.albums.iter().map(Thing::from), at, focused, size.0);
                    (albums, 10.0 + 220.0 + 76.0)
                }
                Found::Songs => {
                    let things = self.results.songs.iter().map(|s| Thing { now: now == Some(s.item), ..Thing::from(s) });
                    songs.draw(images, CoverKind::Song, things, at, focused, size.0);
                    (songs, 104.0)
                }
            };
            row.covers = shelf.covers.clone().into();
            row.scroll = shelf.scroll;
            rows.push(row);
            y += HEAD + height + SPACE;
        }
        data.set_none(rows.is_empty() && !self.answered.is_empty() && self.answered == self.keyboard.text);
        sync(&self.rows, rows);
        data.set_rows(self.rows.clone().into());
        data.set_raised(raised);
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        (!self.in_results).then_some(&mut self.keyboard)
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Changed => cx.after(&self.typing, TimerMode::SingleShot, Duration::from_millis(300), Self::search),
            Event::Leave if !self.results.rows().is_empty() => {
                self.in_results = true;
                self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_goes_to_the_letters_then_leaves() {
        let mut page = SearchPage::new();
        page.focus = Focus::new(&[3, 3, 3], Vertical::Remember);
        page.focus.set(2, 1);
        page.in_results = true;
        assert!(page.leave_results());
        assert_eq!((page.in_results, page.focus.row()), (false, 0), "Down enters the first row");
        assert!(!page.leave_results(), "the next Back is the page's");
    }
}
