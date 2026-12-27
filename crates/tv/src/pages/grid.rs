use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::{Client, Error, MUSIC, Result, VIDEOS, encode};
use fliks_core::focus::{Focus, Key};
use fliks_core::models::{Collection, Entry, Filmography, Genre, Kind, Library, List, Listed, Media, Page as Paged};
use fliks_core::music::queue::{Queue, random};
use fliks_core::music::{self, Artist, Playlist, Track, by};
use fliks_core::watch_queue;
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};

use super::player::{self, Queued};
use super::{Cmd, Cx, MARGIN, Page, Section, artist::ArtistPage, disc::DiscPage, title};
use crate::covers::{Thing, cover};
use crate::cursor::Cursor;
use crate::draw::{self, slots, sync};
use crate::prefs;
use crate::sheet::{Sheet, Shown, row};
use crate::shelf::Follow;
use crate::songs::{Line, SongList, WITH_COVER};
use crate::{AppWindow, Card, Cover, CoverKind, GridData, Head, Row, RowIcon, RowKind, Screen, Title, View};

/// Rows of cells kept alive: those in view and one before, one after.
const ROWS: usize = 5;
const PAGE_SIZE: usize = 60;
const GAP: f32 = 28.0;
/// The old view has left after this long, `Motion.quick`.
const LEAVE: Duration = Duration::from_millis(130);
/// How much of the screen the rows have, under the first line of the page.
const VIEW: f32 = 784.0;
/// ponytail: the history is read once, its latest entries only; page it if people miss older ones.
const HISTORY: usize = 100;

/// Titles gathered by something else than a library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Set {
    Collection(i64),
    /// And whether it plays on by itself.
    Playlist(i64, bool),
    /// The account's queue, found again at each read: its id changes when it is cleared.
    Queue,
    Person(i64),
}

#[derive(Clone, PartialEq)]
enum Pick {
    View(View),
    Unwatched,
    Genre(Option<String>),
    Sort(Title),
}

enum Item {
    Title(Box<Media>),
    Artist(Artist),
    Song(Box<Track>),
    Playlist(Playlist),
    /// A collection or a playlist of films, drawn as a title with its first poster.
    Set(Set, Box<Media>),
    /// A row of such a playlist, by its own number: OK plays it and those after it.
    Listed(Box<Media>, i64, Queued),
}

impl Item {
    fn id(&self) -> i64 {
        match self {
            Self::Title(media) | Self::Set(_, media) => media.id,
            Self::Artist(artist) => artist.id,
            Self::Song(track) => track.item_id,
            Self::Playlist(list) => list.id,
            Self::Listed(_, row, _) => *row,
        }
    }
}

/// What has focus: an item, or a control above them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zone {
    Items,
    View,
    Shuffle,
    Filter,
    /// "Clear queue".
    Clear,
}

impl View {
    /// The parts a library has.
    fn of(kinds: &[Kind]) -> Vec<Self> {
        let films = [(Kind::Movie, Self::Movies), (Kind::Series, Self::Shows)];
        let films: Vec<Self> = films.into_iter().filter(|(kind, _)| kinds.contains(kind)).map(|(_, view)| view).collect();
        let music = kinds.contains(&Kind::Album);
        let gathered = [Self::Collections, Self::Lists, Self::Favourites, Self::History];
        let gathered = gathered.into_iter().filter(|_| !films.is_empty());
        match music {
            true => films.iter().copied().chain([Self::Albums, Self::Artists, Self::Songs, Self::Playlists]).chain(gathered).collect(),
            false => std::iter::once(Self::Titles).chain(gathered).collect(),
        }
    }

    fn named(self) -> (Title, RowIcon) {
        match self {
            Self::Titles => (Title::AllTitles, RowIcon::Film),
            Self::Collections => (Title::Collections, RowIcon::Collection),
            Self::Lists => (Title::Playlists, RowIcon::Playlist),
            Self::Favourites => (Title::Favourites, RowIcon::Heart),
            Self::History => (Title::History, RowIcon::History),
            Self::Set => (Title::None, RowIcon::None),
            Self::Movies => (Title::Movies, RowIcon::Film),
            Self::Shows => (Title::Shows, RowIcon::Show),
            Self::Albums => (Title::Albums, RowIcon::Disc),
            Self::Artists => (Title::Artists, RowIcon::Account),
            Self::Songs => (Title::Songs, RowIcon::Song),
            Self::Playlists => (Title::Playlists, RowIcon::Playlist),
        }
    }

    /// Films and shows: the sort picked there is kept for the next time.
    fn video(self) -> bool {
        matches!(self, Self::Titles | Self::Movies | Self::Shows)
    }

    /// The first is how it opens.
    fn sorts(self) -> &'static [Title] {
        match self {
            Self::Titles | Self::Movies | Self::Shows => &[Title::ByAdded, Title::ByTitle, Title::ByYear],
            Self::Albums => &[Title::ByAdded, Title::ByTitle, Title::ByArtist, Title::ByYear],
            Self::Songs => &[Title::ByTitle, Title::ByAlbum, Title::ByAdded, Title::ByPlays, Title::ByPlayed],
            _ => &[],
        }
    }

    fn music(self) -> bool {
        matches!(self, Self::Albums | Self::Artists | Self::Songs | Self::Playlists)
    }

    /// The width of a column, about, how much taller than wide a picture is, and the text under it.
    fn shape(self) -> (f32, f32, f32) {
        match self {
            Self::Titles | Self::Movies | Self::Shows => (250.0, 1.5, 66.0),
            Self::Collections | Self::Lists | Self::Favourites | Self::History | Self::Set => (250.0, 1.5, 66.0),
            Self::Artists => (250.0, 1.0, 48.0),
            _ => (300.0, 1.0, 76.0),
        }
    }
}

/// A library, one of its parts at a time, or the titles of a `Set`.
pub struct GridPage {
    library: i64,
    /// What it holds; empty when not known.
    kinds: Vec<Kind>,
    set: Option<Set>,
    heading: String,
    views: Vec<View>,
    view: View,
    /// The view just picked, while the old one leaves.
    coming: Option<View>,
    leave: Timer,
    turn: Rc<VecModel<i32>>,
    items: Vec<Item>,
    total: usize,
    pages: usize,
    loading: bool,
    /// Re-reads of the list not answered yet: a next page asked then would have them thrown away.
    refreshing: usize,
    loaded: bool,
    focus: Focus,
    follow: Follow,
    /// Set from the width of the page.
    cols: usize,
    width: f32,
    genres: Vec<String>,
    genre: Option<String>,
    /// Only what was not watched; films and shows.
    unwatched: bool,
    sort: Title,
    zone: Zone,
    /// The place in the list of the last title "Surprise me" opened.
    surprised: Option<usize>,
    /// The press whose title is still wanted: any other button takes it back.
    surprising: Option<u64>,
    /// The list of the views, or that of "Sort and filter", is open.
    picking: bool,
    picks: Cursor<Pick>,
    offset: f32,
    cells: Rc<VecModel<Card>>,
    covers: Rc<VecModel<Cover>>,
    songs: SongList,
    choices: Shown,
    names: Shown,
}

/// How many columns of about `wanted` fit the page, and how wide they are.
fn columns(room: f32, wanted: f32) -> (usize, f32) {
    let cols = ((room + GAP) / wanted).round().max(1.0);
    (cols as usize, (room - (cols - 1.0) * GAP) / cols)
}

impl GridPage {
    pub fn new(library: Library) -> Self {
        Self { kinds: library.media_types.clone(), ..Self::of(library.id, View::of(&library.media_types)) }
    }

    pub fn set(set: Set, name: String) -> Self {
        Self { set: Some(set), heading: name, ..Self::of(0, vec![View::Set]) }
    }

    fn of(library: i64, views: Vec<View>) -> Self {
        let view = views[0];
        Self {
            library,
            kinds: Vec::new(),
            set: None,
            heading: String::new(),
            views,
            view,
            coming: None,
            leave: Timer::default(),
            turn: Rc::new(vec![0].into()),
            items: Vec::new(),
            total: 0,
            pages: 0,
            loading: false,
            refreshing: 0,
            loaded: false,
            focus: Focus::grid(0, 1),
            follow: Follow::default(),
            cols: 1,
            width: 1.0,
            genres: Vec::new(),
            genre: None,
            unwatched: false,
            sort: view.sorts().first().copied().unwrap_or(Title::None),
            zone: Zone::Items,
            surprised: None,
            surprising: None,
            picking: false,
            picks: Cursor::default(),
            offset: 0.0,
            cells: Rc::default(),
            covers: Rc::default(),
            songs: SongList::default(),
            choices: Shown::default(),
            names: Shown::default(),
        }
    }

    fn query(&self) -> String {
        self.path(self.pages + 1, PAGE_SIZE)
    }

    fn path(&self, page: usize, limit: usize) -> String {
        let (sort, order) = match self.sort {
            Title::ByTitle => ("title", "ASC"),
            Title::ByAlbum => ("album", "ASC"),
            Title::ByArtist => ("author", "ASC"),
            Title::ByYear => ("year", "DESC"),
            Title::ByPlays => ("plays", "DESC"),
            Title::ByPlayed => ("played", "DESC"),
            _ => ("added", "DESC"),
        };
        let genre = self.genre.as_deref().map(|g| format!("&genre={}", encode(g))).unwrap_or_default();
        let unwatched = if self.unwatched { "&excludeWatched=true" } else { "" };
        let range = format!("libraryId={}&limit={limit}&page={page}", self.library);
        let titles = |kind: &str| format!("/api/media?{range}{kind}&sortBy={sort}&sortOrder={order}{genre}{unwatched}");
        match self.view {
            View::Titles => titles(""),
            View::Movies => titles("&type=movie"),
            View::Shows => titles("&type=series"),
            View::Albums => titles("&type=album"),
            View::Artists => format!("/api/persons?{range}&role=artist&sortBy=name"),
            View::Songs => format!("/api/tracks?{range}&sortBy={sort}&sortOrder={order}"),
            View::Playlists | View::Lists => "/api/playlists".into(),
            View::Collections => format!("/api/collections?libraryId={}", self.library),
            View::Favourites => format!("/api/likes?libraryId={}", self.library),
            View::History => format!("/api/playback/history?limit={HISTORY}&libraryId={}", self.library),
            View::Set => match self.set {
                Some(Set::Collection(id)) => format!("/api/collections/{id}"),
                Some(Set::Playlist(id, _)) => watch_queue::items(id),
                Some(Set::Queue) => watch_queue::LISTS.into(),
                Some(Set::Person(id)) => format!("/api/persons/{id}"),
                None => String::new(),
            },
        }
    }

    /// The saved choice is for a list read from its start, not for its further pages.
    fn take_sort(&mut self, saved: u8) {
        if self.pages == 0 && self.view.video() {
            self.sort = self.view.sorts().get(usize::from(saved)).copied().unwrap_or(Title::ByAdded);
        }
    }

    /// Reads again all that is shown, in one go; the focus stays on its item.
    fn refresh(&mut self, cx: &mut Cx) {
        // The server caps a page of artists and songs: longer lists stay as they are.
        if self.pages == 0 || self.loading || self.pages > 1 && matches!(self.view, View::Artists | View::Songs) {
            return;
        }
        let path = self.path(1, self.pages * PAGE_SIZE);
        let (asked, view, set, kinds) = (path.clone(), self.view, self.set, self.kinds.clone());
        let queue = cx.title_text(Title::Queue);
        self.refreshing += 1;
        cx.spawn(
            move |c| ask(c, view, set, &kinds, &path, &queue),
            move |page: &mut Self, cx, found| {
                let found = match found {
                    Ok(found) => Some(found),
                    Err(Error::SignedOut) => {
                        cx.cmds.push(Cmd::SignIn);
                        None
                    }
                    Err(e) => {
                        if e.passes() {
                            cx.cmds.push(Cmd::Partial);
                        }
                        None
                    }
                };
                page.refreshed(view, &asked, found);
            },
        );
    }

    /// The list read again, `None` when it could not be had.
    fn refreshed(&mut self, view: View, asked: &str, found: Option<(Vec<Item>, Option<usize>)>) {
        self.refreshing -= 1;
        if let Some(found) = found
            && !self.loading
            && self.view == view
            && self.path(1, self.pages * PAGE_SIZE) == asked
        {
            self.replace(found);
        }
    }

    /// The focus is near the last title read, and the next page can be asked.
    fn wants_more(&self) -> bool {
        let near_end = (self.focus.row() + 8) * self.cols >= self.items.len();
        near_end && !self.loading && self.refreshing == 0 && self.items.len() < self.total
    }

    fn replace(&mut self, (items, total): (Vec<Item>, Option<usize>)) {
        let at = self.at();
        let id = self.items.get(at).map(Item::id);
        self.total = total.unwrap_or(items.len());
        self.items = items;
        self.focus.resize_grid(self.items.len(), self.cols);
        let at = self.items.iter().position(|i| Some(i.id()) == id).unwrap_or(at.min(self.items.len().saturating_sub(1)));
        self.focus.set(at / self.cols, at % self.cols);
    }

    /// Rewind and Forward move by a screen.
    fn jump(&mut self, key: Key) -> bool {
        let pitch = if self.view == View::Songs { WITH_COVER } else { self.pitch() };
        let rows = (VIEW / pitch).ceil().max(1.0) as usize;
        let row = self.focus.row();
        let last = self.items.len().div_ceil(self.cols).saturating_sub(1);
        let to = if key == Key::Rewind { row.saturating_sub(rows) } else { (row + rows).min(last) };
        self.focus.set(to, self.focus.col());
        to != row
    }

    fn add(&mut self, (items, total): (Vec<Item>, Option<usize>)) {
        if self.pages == 0 {
            self.items.clear();
            self.focus = Focus::grid(0, 1);
        }
        let known = self.items.len() + items.len();
        self.items.extend(items);
        self.total = total.unwrap_or(known);
        self.pages += 1;
        self.loading = false;
        self.loaded = true;
        self.focus.resize_grid(self.items.len(), self.cols);
    }

    /// Next to the music's playlists, those of the films say so.
    fn named(&self, view: View) -> (Title, RowIcon) {
        let (title, icon) = view.named();
        let twice = view == View::Lists && self.views.contains(&View::Playlists);
        (if twice { Title::VideoPlaylists } else { title }, icon)
    }

    /// What is above the items, from left to right.
    fn controls(&self) -> Vec<Zone> {
        let view = self.coming.unwrap_or(self.view);
        let surprise = view.video() && self.coming.is_none() && self.total > 1;
        let clear = self.set == Some(Set::Queue) && !self.items.is_empty();
        let all = [
            (Zone::View, self.views.len() > 1),
            (Zone::Shuffle, view.music() || surprise),
            (Zone::Filter, !view.sorts().is_empty()),
            (Zone::Clear, clear),
        ];
        all.into_iter().filter(|(_, there)| *there).map(|(zone, _)| zone).collect()
    }

    fn zone(&self) -> Zone {
        match self.zone {
            Zone::Items if self.items.is_empty() => self.controls().first().copied().unwrap_or(Zone::Items),
            // The list can shrink to one title while the button has focus.
            Zone::Shuffle | Zone::Clear if !self.controls().contains(&self.zone) => self.controls().first().copied().unwrap_or(Zone::Items),
            zone => zone,
        }
    }

    /// Opens one title of the list as filtered, asked for alone.
    fn surprise(&mut self, cx: &mut Cx) {
        let number = cx.sought.begin(cx.id);
        self.surprising = Some(number);
        self.ask_surprise(another(self.total, self.surprised, random), number, true, cx);
    }

    fn ask_surprise(&mut self, at: usize, number: u64, again: bool, cx: &mut Cx) {
        self.surprised = Some(at);
        let path = self.path(at + 1, 1);
        cx.spawn(
            move |c| c.get::<Paged<Media>>(&path),
            move |page: &mut Self, cx, found| {
                let wanted = page.wants(number, cx);
                // The count was that of the filter before: once more, within the new one.
                if let Ok(found) = &found
                    && wanted
                    && again
                    && let Some(total) = past_the_end(found)
                {
                    return page.ask_surprise(random(total), number, false, cx);
                }
                if !cx.sought.end(number) || !wanted {
                    return;
                }
                match found {
                    Ok(found) => cx.cmds.extend(found.data.into_iter().find(|m| m.kind.supported()).map(|m| Cmd::Open(title(m)))),
                    Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
                    Err(_) => cx.cmds.push(Cmd::ActionFailed),
                }
            },
        );
    }

    /// Whether the answer to that press may still open a page.
    fn wants(&self, number: u64, cx: &Cx) -> bool {
        // The open bar takes the buttons: the page does not hear them.
        cx.id == cx.top && !cx.bar_open && self.surprising == Some(number)
    }

    /// The old items leave, then those of `view` come.
    fn show(&mut self, view: View, cx: &Cx) {
        self.picking = false;
        if self.coming.unwrap_or(self.view) == view {
            return;
        }
        self.coming = Some(view);
        cx.after(&self.leave, TimerMode::SingleShot, LEAVE, |page: &mut Self, cx| {
            let Some(view) = page.coming.take() else { return };
            page.view = view;
            page.sort = view.sorts().first().copied().unwrap_or(Title::None);
            page.genre = None;
            page.unwatched = false;
            page.items.clear();
            (page.pages, page.total, page.loaded) = (0, 0, false);
            (page.focus, page.cols) = (Focus::grid(0, 1), 1);
            let turn = page.turn.row_data(0).unwrap_or(0) + 1;
            page.turn.set_vec(vec![turn]);
            page.load(cx);
        });
    }

    fn open(&self, cx: &mut Cx) {
        let page: Box<dyn Page> = match self.items.get(self.at()) {
            Some(Item::Title(media)) => title((**media).clone()),
            Some(Item::Artist(artist)) => Box::new(ArtistPage::new(artist.clone())),
            Some(Item::Playlist(list)) => Box::new(DiscPage::playlist(list.clone())),
            Some(Item::Set(set, media)) => Box::new(GridPage::set(*set, media.title.clone())),
            Some(Item::Song(track)) if track.playable() => {
                let songs =
                    |items: &[Item]| items.iter().filter_map(|i| if let Item::Song(t) = i { t.song() } else { None }).collect::<Vec<_>>();
                let before = songs(&self.items[..self.at()]).len();
                return cx.cmds.push(Cmd::Song(Queue::new(songs(&self.items), before)));
            }
            // The queue is read by the player itself: a row just plays.
            Some(Item::Listed(_, _, queued)) if self.set == Some(Set::Queue) => return cx.cmds.push(Cmd::Play(queued.target)),
            Some(Item::Listed(..)) => {
                let Some(Set::Playlist(_, autoplay)) = self.set else { return };
                let row = |item: &Item| if let Item::Listed(_, _, queued) = item { Some(queued.clone()) } else { None };
                let queue = player::Queue { items: self.items.iter().filter_map(row).collect(), autoplay };
                return cx.cmds.push(Cmd::PlayList(Rc::new(queue), self.at()));
            }
            _ => return,
        };
        cx.cmds.push(Cmd::Open(page));
    }

    fn at(&self) -> usize {
        self.focus.row() * self.cols + self.focus.col()
    }

    fn pitch(&self) -> f32 {
        let (_, tall, caption) = self.view.shape();
        self.width * tall + caption + GAP
    }

    /// The focused row is the first whole one, down to the end of the list.
    fn scroll(&self) -> f32 {
        let end = self.items.len().div_ceil(self.cols) as f32 * self.pitch() - VIEW;
        (self.focus.row() as f32 * self.pitch()).min(end.max(0.0))
    }

    fn pick(&mut self, cx: &mut Cx) {
        match self.picks.current().cloned() {
            Some(Pick::View(view)) => return self.show(view, cx),
            Some(Pick::Unwatched) => self.unwatched = !self.unwatched,
            Some(Pick::Genre(genre)) => self.genre = genre,
            Some(Pick::Sort(sort)) => {
                self.sort = sort;
                if self.view.video() {
                    let at = self.view.sorts().iter().position(|&s| s == sort).unwrap_or(0) as u8;
                    cx.prefs.settings.sorts.insert(prefs::account(&cx.client), at);
                    cx.save_prefs();
                }
            }
            None => return,
        }
        self.pages = 0;
        self.load(cx);
    }

    /// Not before the first titles: they would take the keys from the list.
    fn open_picks(&mut self, zone: Zone) {
        if !self.loaded {
            return;
        }
        self.picking = true;
        self.picks = Cursor::default();
        self.picks.set(self.views.iter().copied().map(Pick::View).filter(|_| zone == Zone::View).collect(), Vec::new());
        self.picks.focus(&Pick::View(self.view));
        self.offset = 0.0;
    }

    fn control_key(&mut self, key: Key, zone: Zone, cx: &mut Cx) {
        if self.picking {
            match key {
                Key::Ok => self.pick(cx),
                Key::Back | Key::Left | Key::Right => self.picking = false,
                _ => drop(self.picks.press(key)),
            }
            return;
        }
        let controls = self.controls();
        let at = controls.iter().position(|&c| c == zone).unwrap_or(0);
        match key {
            Key::Ok if zone == Zone::Shuffle && self.view.video() => self.surprise(cx),
            Key::Ok if zone == Zone::Shuffle => {
                let library = self.library;
                cx.listen::<Self>(true, move |c| music::any(c, library));
            }
            Key::Ok if zone == Zone::Clear => cx.cmds.push(Cmd::AskClearQueue),
            Key::Ok => self.open_picks(zone),
            Key::Left => self.zone = controls[at.saturating_sub(1)],
            Key::Right => self.zone = controls[(at + 1).min(controls.len() - 1)],
            Key::Up => cx.cmds.push(Cmd::OpenBar),
            Key::Down if !self.items.is_empty() => {
                self.zone = Zone::Items;
                self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
            }
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {}
        }
    }

    /// The list of the views, or the one under "Sort and filter".
    fn draw_choices(&mut self, data: &GridData, zone: Zone) {
        let genres = std::iter::once(None).chain(self.genres.iter().cloned().map(Some)).map(Pick::Genre);
        let narrows = !self.genres.is_empty() && !matches!(self.view, View::Songs | View::Artists | View::Playlists);
        let picks: Vec<Pick> = match zone {
            Zone::View => self.views.iter().copied().map(Pick::View).collect(),
            Zone::Filter => {
                let unwatched = self.view.video().then_some(Pick::Unwatched).into_iter();
                unwatched.chain(self.view.sorts().iter().copied().map(Pick::Sort)).chain(genres.filter(|_| narrows)).collect()
            }
            _ => return,
        };
        self.picks.set(picks.clone(), Vec::new());
        let head = |head| Row { kind: RowKind::Header, head, ..row() };
        let (mut rows, mut focus) = (Vec::new(), None);
        for pick in &picks {
            match pick {
                Pick::Genre(None) => rows.push(head(Head::Genre)),
                Pick::Sort(sort) if self.view.sorts().first() == Some(sort) => rows.push(head(Head::Sort)),
                _ => {}
            }
            if self.picking && self.picks.current() == Some(pick) {
                focus = Some(rows.len());
            }
            rows.push(match pick {
                Pick::View(view) => {
                    let (title, icon) = self.named(*view);
                    Row { title, icon, check: self.coming.unwrap_or(self.view) == *view, ..row() }
                }
                Pick::Unwatched => Row { title: Title::Unwatched, switch: true, on: self.unwatched, ..row() },
                Pick::Genre(None) => Row { title: Title::EveryGenre, check: self.genre.is_none(), ..row() },
                Pick::Genre(Some(g)) => Row { text: g.as_str().into(), check: self.genre.as_ref() == Some(g), ..row() },
                Pick::Sort(sort) => Row { title: *sort, check: self.sort == *sort, ..row() },
            });
        }
        let mut sheet = Sheet::new(480.0);
        sheet.list(rows, focus, 6, &mut self.offset);
        // Each list keeps its rows while it fades.
        if zone == Zone::View {
            data.set_views(self.names.show(sheet));
        } else {
            data.set_choices(self.choices.show(sheet));
        }
    }

    fn draw_items(&mut self, data: &GridData, cx: &mut Cx, focused: bool) {
        let (cols, width, at) = (self.cols, self.width, self.at());
        let now = cx.song().map(|s| s.item);
        if self.view == View::Songs {
            let line = |i: usize| match self.items.get(i) {
                Some(Item::Song(t)) => Line {
                    item: t.item_id,
                    title: &t.title,
                    by: by(&t.artists),
                    album: t.album_title.as_deref().unwrap_or_default(),
                    cover: t.poster_url.as_deref(),
                    seconds: t.duration_seconds.unwrap_or(0.0),
                    missing: !t.playable(),
                    ..Line::default()
                },
                _ => Line::default(),
            };
            self.songs.draw(&mut cx.images, self.items.len(), line, &[], (at, focused), VIEW, true, now);
            data.set_songs(self.songs.songs.clone().into());
            data.set_songs_scroll(self.songs.scroll);
        }
        let place = |i: usize| ((i % cols) as f32 * (width + GAP), (i / cols) as i32);
        let first = self.focus.row().saturating_sub(2) * cols;
        let (mut cells, mut covers) = (Vec::new(), Vec::new());
        for index in slots(first, self.items.len(), ROWS * cols) {
            let Some((i, item)) = index.and_then(|i| Some((i, self.items.get(i)?))) else {
                // Its place is kept: the others stay in theirs.
                if self.view.shape().1 > 1.0 {
                    cells.push(Card::default())
                } else {
                    covers.push(Cover::default())
                }
                continue;
            };
            let ((x, row), focused) = (place(i), focused && i == at);
            let (thing, kind) = match item {
                Item::Title(media) | Item::Set(_, media) if media.kind != Kind::Album => {
                    let (image, loaded) = draw::ready(&mut cx.images, draw::poster(media, width.round() as u32));
                    cells.push(Card { image, loaded, x, row, focused, ..poster(media) });
                    continue;
                }
                Item::Listed(media, _, queued) => {
                    let (image, loaded) = draw::ready(&mut cx.images, draw::poster(media, width.round() as u32));
                    let (season, episode) = queued.episode.as_ref().map_or((0, 0), |e| (e.0, e.1));
                    cells.push(Card { image, loaded, x, row, focused, season, episode, ..poster(media) });
                    continue;
                }
                Item::Title(media) | Item::Set(_, media) => (Thing::from(&**media), CoverKind::Cover),
                Item::Artist(artist) => (Thing::from(artist), CoverKind::Round),
                Item::Playlist(list) => (Thing::from(list), CoverKind::Cover),
                Item::Song(_) => continue,
            };
            covers.push(Cover { x, row, focused, ..cover(&mut cx.images, thing, kind, width) });
        }
        sync(&self.cells, cells);
        sync(&self.covers, covers);
        data.set_cells(self.cells.clone().into());
        data.set_covers(self.covers.clone().into());
    }
}

/// A place under `total`, two or more, that is not `last`; `random(n)` is below `n`.
fn another(total: usize, last: Option<usize>, random: impl Fn(usize) -> usize) -> usize {
    match last.filter(|&last| last < total) {
        Some(last) => (last + 1 + random(total - 1)) % total,
        None => random(total),
    }
}

/// The server does not say how many there are: a full page may have a next one.
fn unknown(items: Vec<Item>) -> (Vec<Item>, Option<usize>) {
    let more = items.len() == PAGE_SIZE;
    (items, more.then_some(usize::MAX))
}

/// A server without the library filter answers for all: at least the kind fits.
fn fits(kinds: &[Kind], kind: Kind) -> bool {
    kinds.is_empty() || kinds.contains(&kind)
}

/// Each title once, in the order met, as the whole list.
fn titles(list: impl IntoIterator<Item = Media>) -> (Vec<Item>, Option<usize>) {
    let mut seen = HashSet::new();
    let list = list.into_iter().filter(|m| m.kind.supported() && m.kind != Kind::Album && seen.insert(m.id));
    whole(list.map(|m| Item::Title(Box::new(m))).collect())
}

fn whole(items: Vec<Item>) -> (Vec<Item>, Option<usize>) {
    let total = items.len();
    (items, Some(total))
}

/// The collections or the playlists with something to watch.
fn sets(lists: Vec<Playlist>, of: fn(&Playlist) -> Set) -> (Vec<Item>, Option<usize>) {
    let set = |l: Playlist| {
        let set = of(&l);
        let poster_url = l.cover_image_url.or_else(|| l.posters.into_iter().next());
        Item::Set(set, Box::new(Media { id: l.id, title: l.name, poster_url, ..Media::default() }))
    };
    whole(lists.into_iter().map(set).collect())
}

/// The titles of a `Set`; of a person's work behind the camera, only what they directed.
fn members(c: &Client, set: Set, path: &str) -> Result<Vec<Media>> {
    let of = |entries: Vec<Entry>| entries.into_iter().map(|e| e.media);
    Ok(match set {
        Set::Collection(_) => of(c.get::<Collection>(path)?.entries).collect(),
        // Their rows are items, not titles: `ask` reads them.
        Set::Playlist(..) | Set::Queue => Vec::new(),
        Set::Person(_) => {
            let work = c.get::<Filmography>(path)?;
            let directed = work.crew.into_iter().filter(|e| e.job.as_deref().is_some_and(|j| j.eq_ignore_ascii_case("director")));
            of(work.cast).chain(directed.map(|e| e.media)).collect()
        }
    })
}

/// A row of a playlist: a film or one episode, with what the row says of it.
fn listed(entry: Entry) -> Option<Item> {
    let queued = Queued::of(&entry)?;
    let Entry { mut media, watched, progress_percent, item_id, .. } = entry;
    (media.watched, media.progress_percent) = (watched, progress_percent);
    Some(Item::Listed(Box::new(media), item_id, queued))
}

/// A title's poster, with how far it was watched.
fn poster(media: &Media) -> Card {
    let progress = if media.progress_percent < 100.0 { media.progress_percent / 100.0 } else { 0.0 };
    Card { title: media.title.as_str().into(), watched: media.watched, progress, shown: true, ..Card::default() }
}

/// One page of a view, and how many items there are when it is known.
fn ask(c: &Client, view: View, set: Option<Set>, kinds: &[Kind], path: &str, queue: &str) -> Result<(Vec<Item>, Option<usize>)> {
    Ok(match view {
        View::Set => match set {
            Some(Set::Playlist(..)) => whole(c.get_of::<List<Entry>>(VIDEOS, path)?.0.into_iter().filter_map(listed).collect()),
            Some(Set::Queue) => {
                let rows = watch_queue::read(c)?.map(|q| q.rows).unwrap_or_default();
                whole(rows.into_iter().filter_map(listed).collect())
            }
            Some(set) => titles(members(c, set, path)?),
            None => whole(Vec::new()),
        },
        // As the web: a saga with one film here is not worth a page.
        View::Collections => {
            let lists = c.get_of::<List<Playlist>>(VIDEOS, path)?.0;
            sets(lists.into_iter().filter(|l| l.item_count > 1).collect(), |l| Set::Collection(l.id))
        }
        View::Lists => {
            let mut lists = c.get_of::<List<Playlist>>(VIDEOS, path)?.0;
            lists.retain(|l| l.item_count > 0);
            // The queue comes first, under this box's word for it rather than the one it was made with.
            lists.sort_by_key(|l| !l.is_queue());
            lists.iter_mut().filter(|l| l.is_queue()).for_each(|l| l.name = queue.into());
            sets(lists, |l| if l.is_queue() { Set::Queue } else { Set::Playlist(l.id, l.auto_play) })
        }
        View::Favourites => {
            let liked = c.get_of::<List<Listed>>(VIDEOS, path)?.0;
            titles(liked.into_iter().filter(|l| l.season_id.is_none() && l.episode_id.is_none()).map(Media::from))
        }
        View::History => {
            let played = c.get_of::<Paged<Listed>>(VIDEOS, path)?.data.into_iter().map(Media::from);
            titles(played.filter(|m| fits(kinds, m.kind)))
        }
        View::Artists => unknown(c.get::<List<Artist>>(path)?.0.into_iter().map(Item::Artist).collect()),
        View::Songs => unknown(c.get::<List<Track>>(path)?.0.into_iter().map(|t| Item::Song(Box::new(t))).collect()),
        View::Playlists => {
            let lists = c.get_of::<List<Playlist>>(MUSIC, path)?.0.into_iter().filter(|l| l.item_count > 0);
            (lists.map(Item::Playlist).collect(), None)
        }
        _ => {
            let page = c.get::<Paged<Media>>(path)?;
            let total = (!page.data.is_empty()).then_some(page.total);
            (page.data.into_iter().filter(|m| m.kind.supported()).map(|m| Item::Title(Box::new(m))).collect(), total)
        }
    })
}

impl Page for GridPage {
    fn screen(&self) -> Screen {
        Screen::Grid
    }

    fn section(&self) -> Option<Section> {
        self.set.is_none().then_some(Section::Library(self.library))
    }

    fn load(&mut self, cx: &mut Cx) {
        self.take_sort(cx.prefs.settings.sorts.get(&prefs::account(&cx.client)).copied().unwrap_or(0));
        self.loading = true;
        let path = self.query();
        let (asked, view, set, kinds) = (path.clone(), self.view, self.set, self.kinds.clone());
        let queue = cx.title_text(Title::Queue);
        let work = move |c: &Client| ask(c, view, set, &kinds, &path, &queue);
        // An answer to an older choice is stale.
        if self.pages == 0 {
            cx.fetch(work, move |page: &mut Self, _, found| {
                // Two answers for a first page would list it twice.
                if page.pages == 0 && page.view == view && page.query() == asked {
                    page.add(found);
                }
            });
        } else {
            // The titles shown stay when the next ones cannot be had: the next key asks again.
            cx.spawn(work, move |page: &mut Self, cx, found| {
                if page.view != view || page.query() != asked {
                    return;
                }
                match found {
                    Ok(found) => page.add(found),
                    Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
                    Err(_) => page.loading = false,
                }
            });
        }
        if self.genres.is_empty() && self.set.is_none() {
            let path = format!("/api/media/genres?libraryId={}", self.library);
            cx.spawn(
                move |c| c.get::<List<Genre>>(&path),
                |page: &mut Self, _, found| page.genres = found.map(|l| l.0.into_iter().map(|g| g.genre).collect()).unwrap_or_default(),
            );
        }
    }

    /// Yes to "Clear the queue?".
    fn chosen(&mut self, _index: usize, cx: &mut Cx) {
        cx.spawn(watch_queue::current, |_: &mut Self, cx, found| match found {
            Ok(Some(list)) => cx.act("DELETE", list, serde_json::Value::Null, |_: &mut Self, cx| cx.cmds.push(Cmd::Back)),
            Ok(None) => cx.cmds.push(Cmd::Back),
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        });
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        self.surprising = None;
        if changed {
            self.refresh(cx);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        self.surprising = None;
        if self.zone() != Zone::Items {
            return self.control_key(key, self.zone(), cx);
        }
        match key {
            Key::Ok => self.open(cx),
            // A list's row plays: Menu opens its title, the show's for an episode.
            Key::Menu => {
                if let Some(Item::Listed(media, ..)) = self.items.get(self.at()) {
                    cx.cmds.push(Cmd::Open(title((**media).clone())));
                }
            }
            Key::Back if self.focus.row() > 0 => self.focus.set(0, 0),
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Up if self.focus.row() == 0 => self.zone = self.controls().first().copied().unwrap_or(Zone::Items),
            _ => {
                let moved = match key {
                    Key::Rewind | Key::Forward => self.jump(key),
                    _ => self.focus.press(key),
                };
                if moved {
                    self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
                }
                if self.wants_more() {
                    self.load(cx);
                }
            }
        }
    }

    fn at_top(&self) -> bool {
        // The songs scroll under the controls, which stay.
        self.view == View::Songs || self.focus.row() == 0
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<GridData>();
        let room = cx.size().0 - 2.0 * MARGIN;
        let (cols, width) = if self.view == View::Songs { (1, room) } else { columns(room, self.view.shape().0) };
        self.width = width;
        if cols != self.cols {
            self.cols = cols;
            self.focus.resize_grid(self.items.len(), cols);
        }
        let zone = self.zone();
        if self.follow.rested()
            && let Some(Item::Title(media)) = self.items.get(self.at())
        {
            // Ready when its page opens.
            draw::behind(media, cx.size()).and_then(|spec| cx.images.get(spec));
        }
        self.draw_items(&data, cx, cx.focused && zone == Zone::Items);
        let on = |control| cx.focused && !self.picking && zone == control;
        data.set_under_bar(cx.bar_open);
        data.set_cell_width(width);
        data.set_pitch_y(self.pitch());
        data.set_scroll(if self.view == View::Songs { 0.0 } else { self.scroll() });
        data.set_loaded(self.loaded);
        data.set_heading(self.heading.as_str().into());
        data.set_count(if self.view == View::Titles { self.total } else { self.items.len() } as i32);
        data.set_genre(self.genre.as_deref().unwrap_or_default().into());
        data.set_unwatched(self.unwatched);
        data.set_sort(self.sort);
        data.set_sorted(self.view.sorts().first().is_some_and(|&first| first != self.sort));
        data.set_view(self.view);
        data.set_name(self.named(self.coming.unwrap_or(self.view)).0);
        data.set_turn(self.turn.clone().into());
        data.set_leaving(self.coming.is_some());
        let controls = self.controls();
        data.set_can_shuffle(controls.contains(&Zone::Shuffle));
        data.set_can_sort(controls.contains(&Zone::Filter));
        data.set_view_focused(on(Zone::View));
        data.set_surprise(!self.coming.unwrap_or(self.view).music());
        data.set_shuffling(cx.sought.by(cx.id));
        data.set_shuffle_focused(on(Zone::Shuffle));
        data.set_can_clear(controls.contains(&Zone::Clear));
        data.set_clear_focused(on(Zone::Clear));
        data.set_filter_focused(on(Zone::Filter));
        data.set_view_picking(self.picking && zone == Zone::View);
        data.set_picking(self.picking && zone == Zone::Filter);
        self.draw_choices(&data, zone);
    }
}

/// The total to pick in again, when the place asked is past it.
fn past_the_end(found: &Paged<Media>) -> Option<usize> {
    (found.data.is_empty() && found.total > 0).then_some(found.total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::player::Target;

    fn films(ids: &[i64]) -> (Vec<Item>, Option<usize>) {
        let item = |&id| Item::Title(Box::new(Media { id, kind: Kind::Movie, ..Media::default() }));
        (ids.iter().map(item).collect(), Some(ids.len()))
    }

    fn page() -> GridPage {
        GridPage::new(Library { id: 1, name: String::new(), media_types: Vec::new() })
    }

    #[test]
    fn a_sort_picked_elsewhere_waits_for_the_list_to_start_over() {
        let mut page = page();
        page.take_sort(1);
        page.add(films(&[]));
        page.take_sort(2);
        assert!(page.sort == Title::ByTitle);
        page.pages = 0;
        page.take_sort(2);
        assert!(page.sort == Title::ByYear);
    }

    #[test]
    fn forward_and_rewind_move_a_screen_and_stop_at_the_ends() {
        let mut page = page();
        page.cols = 2;
        page.width = 200.0;
        page.add(films(&[1, 2, 3, 4, 5, 6, 7, 8, 9]));
        assert!(page.jump(Key::Forward));
        assert_eq!(page.focus.row(), 2);
        assert!(page.jump(Key::Forward) && !page.jump(Key::Forward));
        assert_eq!(page.focus.row(), 4);
        assert!(page.jump(Key::Rewind));
        assert_eq!(page.focus.row(), 2);
        assert!(page.jump(Key::Rewind) && !page.jump(Key::Rewind));
        assert_eq!(page.focus.row(), 0);
    }

    #[test]
    fn a_refresh_keeps_the_focus_on_its_title() {
        let mut page = page();
        page.cols = 2;
        page.add(films(&[1, 2, 3]));
        page.focus.set(1, 0);
        page.replace(films(&[9, 1, 2, 3]));
        assert_eq!(page.at(), 3);
        page.replace(films(&[9]));
        assert_eq!(page.at(), 0);
    }

    #[test]
    fn no_next_page_is_asked_while_the_list_is_read_again() {
        let ids: Vec<i64> = (1..=60).collect();
        let mut page = page();
        page.cols = 8;
        page.add((films(&ids).0, Some(100)));
        assert!(page.wants_more());
        page.refreshing = 1;
        assert!(!page.wants_more());
        let asked = page.path(1, PAGE_SIZE);
        page.refreshed(View::Titles, &asked, Some((films(&ids[1..]).0, Some(99))));
        assert!(page.wants_more() && page.items.len() == 59);
    }

    #[test]
    fn a_list_shows_each_title_once_and_no_album() {
        let media = |id, kind| Media { id, kind, ..Media::default() };
        let (items, total) = titles([media(2, Kind::Series), media(1, Kind::Movie), media(2, Kind::Series), media(3, Kind::Album)]);
        assert_eq!((items.iter().map(Item::id).collect::<Vec<_>>(), total), (vec![2, 1], Some(2)));
    }

    #[test]
    fn the_history_of_a_films_library_holds_no_series() {
        assert!(fits(&[Kind::Movie], Kind::Movie) && !fits(&[Kind::Movie], Kind::Series) && fits(&[], Kind::Series));
    }

    #[test]
    fn a_page_without_controls_keeps_the_focus_on_its_titles() {
        let mut page = GridPage::set(Set::Person(1), "Someone".into());
        page.add(titles([]));
        assert!(page.zone() == Zone::Items && page.section().is_none());
    }

    #[test]
    fn a_film_list_of_two_or_more_has_the_random_button_and_music_keeps_its_own() {
        let mut page = page();
        assert!(!page.controls().contains(&Zone::Shuffle), "not known yet");
        page.add(films(&[1]));
        assert!(!page.controls().contains(&Zone::Shuffle), "one title");
        page.pages = 0;
        page.add(films(&[1, 2]));
        for (view, there) in [(View::Titles, true), (View::Movies, true), (View::Shows, true), (View::Albums, true)] {
            page.view = view;
            assert_eq!(page.controls().contains(&Zone::Shuffle), there);
        }
        for view in [View::Collections, View::Favourites, View::History, View::Lists] {
            page.view = view;
            assert!(!page.controls().contains(&Zone::Shuffle));
        }
        (page.view, page.total, page.zone) = (View::Titles, 1, Zone::Shuffle);
        assert!(page.zone() != Zone::Shuffle, "the focus leaves a button that left");
    }

    #[test]
    fn a_random_title_is_asked_alone_among_the_filtered_ones() {
        let mut page = page();
        (page.unwatched, page.genre) = (true, Some("Drama".into()));
        let path = page.path(7, 1);
        for part in ["libraryId=1&limit=1&page=7&", "&genre=Drama", "&excludeWatched=true"] {
            assert!(path.contains(part), "{path}");
        }
    }

    #[test]
    fn the_same_title_never_comes_twice_in_a_row() {
        for total in 2..6 {
            for last in 0..total {
                let places: Vec<usize> = (0..total - 1).map(|r| another(total, Some(last), |_| r)).collect();
                assert!(places.iter().all(|&p| p < total && p != last), "{places:?}");
                assert_eq!(places.iter().collect::<HashSet<_>>().len(), total - 1, "every other one can come");
            }
        }
        assert_eq!(another(3, None, |n| n - 1), 2);
    }

    #[test]
    fn a_late_random_title_opens_only_on_the_page_that_asked_and_untouched() {
        let (mut page, mut cx) = (page(), Cx::test());
        page.add(films(&[1, 2]));
        page.surprising = Some(3);
        assert!(page.wants(3, &cx));
        assert!(!page.wants(2, &cx), "an older press");
        cx.bar_open = true;
        assert!(!page.wants(3, &cx), "the bar is open");
        (cx.bar_open, cx.top) = (false, cx.id + 1);
        assert!(!page.wants(3, &cx), "another page is on top");
        cx.top = cx.id;
        page.key(Key::Right, &mut cx);
        assert!(!page.wants(3, &cx), "a button was pressed");
        page.surprising = Some(3);
        page.returned(false, &mut cx);
        assert!(!page.wants(3, &cx), "the viewer went and came back");
    }

    #[test]
    fn a_place_past_the_new_end_is_asked_again() {
        let answer = |data: Vec<Media>, total| Paged { data, total };
        assert_eq!(past_the_end(&answer(Vec::new(), 3)), Some(3));
        assert_eq!(past_the_end(&answer(Vec::new(), 0)), None);
        assert_eq!(past_the_end(&answer(vec![Media::default()], 3)), None);
    }

    #[test]
    fn the_columns_fill_the_page() {
        for (room, wanted, count) in [(1728.0, 250.0, 7), (2388.0, 250.0, 10), (1728.0, 300.0, 6)] {
            let (cols, width) = columns(room, wanted);
            assert_eq!(cols, count);
            assert!((cols as f32 * (width + GAP) - GAP - room).abs() < 0.01);
        }
    }

    #[test]
    fn the_sort_list_waits_for_the_first_titles() {
        let mut page = GridPage::new(Library { id: 1, name: String::new(), media_types: Vec::new() });
        page.open_picks(Zone::Filter);
        assert!(!page.picking);
        page.add((Vec::new(), Some(0)));
        page.open_picks(Zone::Filter);
        assert!(page.picking);
    }

    #[test]
    fn films_have_their_gathered_views_and_music_has_none() {
        let films = [View::Titles, View::Collections, View::Lists, View::Favourites, View::History];
        assert_eq!(View::of(&[Kind::Movie, Kind::Series]), films);
        assert_eq!(View::of(&[]), [View::Titles]);
        assert_eq!(View::of(&[Kind::Album]), [View::Albums, View::Artists, View::Songs, View::Playlists]);
        assert_eq!(View::of(&[Kind::Album, Kind::Movie])[..2], [View::Movies, View::Albums]);
    }

    #[test]
    fn not_watched_is_asked_of_the_server_for_films_and_shows() {
        let mut page = page();
        assert!(!page.query().contains("excludeWatched"));
        page.unwatched = true;
        assert!(page.query().ends_with("&excludeWatched=true"));
    }

    #[test]
    fn a_poster_says_what_was_watched_and_how_far() {
        let film = |json: &str| poster(&serde_json::from_str::<Media>(json).unwrap());
        let seen = film(r#"{"id":1,"title":"A","watched":true,"progressPercent":100}"#);
        assert!(seen.watched && seen.progress == 0.0);
        let started = film(r#"{"id":2,"title":"B","watched":false,"progressPercent":40}"#);
        assert!(!started.watched && started.progress == 0.4);
    }

    #[test]
    fn a_playlist_row_is_one_film_or_one_episode() {
        let row = |item, kind: &str, episode: &str| {
            let json = format!(
                r#"{{"itemId":{item},"media":{{"id":1,"title":"A","type":"{kind}"}},"episode":{episode},"watched":true,"progressPercent":100}}"#
            );
            listed(serde_json::from_str::<Entry>(&json).unwrap())
        };
        let third = r#"{"id":7,"episodeNumber":3,"title":"C","season":{"seasonNumber":2}}"#;
        let Some(Item::Listed(media, 40, queued)) = row(40, "series", third) else { panic!("no episode") };
        assert!(media.watched && queued.target == Target { media: 1, episode: Some(7) });
        assert_eq!(queued.episode, Some((2, 3, Some("C".into()))));
        assert!(matches!(row(41, "movie", "null"), Some(Item::Listed(_, 41, q)) if q.target.episode.is_none()));
        assert!(row(42, "series", "null").is_none() && row(43, "album", "null").is_none());
    }
}
