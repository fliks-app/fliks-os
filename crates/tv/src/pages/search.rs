use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::{Client, Error, Result, VIDEOS, encode};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::keyboard::{Event, Keyboard};
use fliks_core::models::{Kind, List, Media, Page as Paged, Person};
use fliks_core::music::queue::{Queue, Song};
use fliks_core::music::{self, Artist, Track};
use serde_json::Value;
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::artist::ArtistPage;
use super::choice::ChoicePage;
use super::elsewhere::{self, Hit};
use super::grid::{GridPage, Set};
use super::{Cmd, Cx, Page, Section, title};
use crate::covers::{CoverShelf, Thing};
use crate::draw::{self, sync};
use crate::sheet::row;
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, CoverKind, Found, Row, Screen, SearchData, SearchRow, Standing, Title};

/// Where the first row of results is, and where the others go when they have focus.
const RESULTS: f32 = 548.0;
/// A heading, what is under the focused poster, the space before the next row.
const HEAD: f32 = 60.0;
const CAPTION: f32 = 130.0;
const SPACE: f32 = 44.0;

#[derive(Default)]
struct Results {
    titles: Vec<Media>,
    people: Vec<Person>,
    artists: Vec<Artist>,
    albums: Vec<Media>,
    songs: Vec<Song>,
    elsewhere: Vec<Hit>,
}

impl Results {
    /// The rows that have something, and how many.
    fn rows(&self) -> Vec<(Found, usize)> {
        let all = [
            (Found::Titles, self.titles.len()),
            (Found::People, self.people.len()),
            (Found::Artists, self.artists.len()),
            (Found::Albums, self.albums.len()),
            (Found::Songs, self.songs.len()),
            (Found::Elsewhere, self.elsewhere.len()),
        ];
        all.into_iter().filter(|(_, count)| *count > 0).collect()
    }
}

/// Those whose page has something: asked by trade, so that other namesakes take no place.
fn people(c: &Client, text: &str) -> Result<Vec<Person>> {
    let q = encode(text);
    let ask = |department: &str| c.get::<List<Person>>(&format!("/api/persons/search?q={q}&department={department}&limit=50"));
    let (acting, directing) = std::thread::scope(|s| {
        let directing = s.spawn(|| ask("Directing"));
        (ask("Acting"), directing.join().expect("people"))
    });
    match (acting, directing) {
        (Err(e), Err(_)) => Err(e),
        (acting, directing) => Ok(merged(acting.map(|l| l.0).unwrap_or_default(), directing.map(|l| l.0).unwrap_or_default())),
    }
}

/// Alternated, so that a director is not behind fifty actors; a server before 7.2 ignores the trade asked.
fn merged(acting: Vec<Person>, directing: Vec<Person>) -> Vec<Person> {
    let (mut acting, mut directing) = (acting.into_iter(), directing.into_iter());
    let mut all: Vec<Person> = Vec::new();
    loop {
        let pair = [acting.next(), directing.next()];
        if pair.iter().all(Option::is_none) {
            return all;
        }
        for person in pair.into_iter().flatten() {
            let works = person.departments.iter().any(|d| d == "Acting" || d == "Directing");
            if works && !all.iter().any(|p| p.id == person.id) {
                all.push(person);
            }
        }
    }
}

fn find(c: &Client, text: &str, with_music: bool) -> Result<Results> {
    let videos = c.get_of::<Paged<Media>>(VIDEOS, &format!("/api/media?q={}&page=1&limit=20", encode(text)))?.data;
    let found = if with_music { music::search(c, text)? } else { music::Found::default() };
    Ok(Results {
        titles: videos,
        people: Vec::new(),
        artists: found.artists,
        albums: found.albums,
        songs: found.tracks.iter().filter_map(Track::song).collect(),
        elsewhere: Vec::new(),
    })
}

/// A title on its way to being asked for: each list picks one thing.
struct Asking {
    hit: Hit,
    /// Those that take it: two or more are offered.
    libraries: Vec<Value>,
    library: usize,
    /// A show's: with two or more, the first or all of them are offered.
    seasons: Vec<i64>,
    first_only: bool,
    step: Step,
}

#[derive(PartialEq)]
enum Step {
    /// The show's seasons are on their way.
    Waiting,
    Library,
    Season,
    Dialog,
}

pub struct SearchPage {
    keyboard: Keyboard,
    results: Results,
    focus: Focus,
    in_results: bool,
    follow: Follow,
    /// The people of a query, until they can take their place.
    late: Option<(String, Vec<Person>)>,
    /// The query whose people are in the results.
    peopled: String,
    /// The titles elsewhere are still on their way.
    looking: bool,
    /// The one being asked for.
    asking: Option<Asking>,
    /// The person's libraries, for the titles elsewhere.
    libraries: Vec<Value>,
    shelf: Shelf,
    /// For the people, the artists, the albums, the songs and the titles elsewhere.
    covers: [CoverShelf; 5],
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
            late: None,
            peopled: String::new(),
            looking: false,
            asking: None,
            libraries: Vec::new(),
            shelf: Shelf::default(),
            covers: Default::default(),
            rows: Rc::default(),
            answered: String::new(),
            typing: Timer::default(),
            chars: Rc::default(),
        }
    }

    fn set(&mut self, mut results: Results, answered: String) {
        // The same query asked again: its people are here already, and may have answered first.
        if self.peopled == answered {
            results.people = std::mem::take(&mut self.results.people);
        } else {
            self.peopled.clear();
        }
        // Kept while it is asked again, so that coming back finds the row where it was.
        if self.answered == answered && results.titles.len() < elsewhere::FEW {
            results.elsewhere = std::mem::take(&mut self.results.elsewhere);
        }
        self.looking = false;
        self.results = results;
        self.answered = answered;
        self.count_rows();
        self.place_people();
    }

    fn count_rows(&mut self) {
        let counts: Vec<usize> = self.results.rows().iter().map(|r| r.1).collect();
        self.in_results &= !counts.is_empty();
        self.focus = Focus::new(if counts.is_empty() { &[0] } else { &counts }, Vertical::Remember);
    }

    /// Its row is the last: it takes no one's place.
    fn set_elsewhere(&mut self, hits: Vec<Hit>) {
        let (row, col) = (self.focus.row(), self.focus.col());
        (self.results.elsewhere, self.looking) = (hits, false);
        let was = self.in_results;
        self.count_rows();
        if was && self.in_results {
            self.focus.set(row, col);
        }
    }

    /// The library has little or nothing: what the server knows outside it.
    fn look_elsewhere(&mut self, cx: &mut Cx) {
        let asked = self.answered.clone();
        let text = asked.trim().to_owned();
        if self.results.titles.len() >= elsewhere::FEW || text.chars().count() < 2 {
            return;
        }
        self.looking = true;
        cx.spawn(
            move |c| Ok(elsewhere::search(c, &text)),
            move |page: &mut Self, _, found| {
                if page.keyboard.text == asked {
                    let (hits, libraries) = found.unwrap_or_default();
                    page.libraries = libraries;
                    page.set_elsewhere(hits);
                }
            },
        );
    }

    /// Puts the people in once their films are there, and never above the focused row.
    fn place_people(&mut self) {
        let here = self.in_results.then(|| self.results.rows().get(self.focus.row()).map(|r| r.0)).flatten();
        if !matches!(here, None | Some(Found::Titles)) {
            return;
        }
        let Some((query, people)) = self.late.take_if(|late| late.0 == self.answered) else { return };
        let col = self.focus.col();
        (self.results.people, self.peopled) = (people, query);
        self.count_rows();
        if here.is_some() {
            self.focus.set(0, col);
        }
    }

    fn search(&mut self, cx: &mut Cx) {
        let query = self.keyboard.text.clone();
        if query.trim().is_empty() {
            // The request for the erased text must not fail the page.
            cx.fetches.begin(cx.id);
            return self.set(Results::default(), String::new());
        }
        let text = query.trim().to_owned();
        let with_music = cx.libraries.iter().any(|l| l.media_types.contains(&Kind::Album));
        let (name, asked) = (text.clone(), query.clone());
        cx.spawn(
            move |c| people(c, &name),
            move |page: &mut Self, _, found| {
                if page.keyboard.text == asked {
                    // A failure leaves the other rows alone.
                    page.late = Some((asked, found.unwrap_or_default()));
                    page.place_people();
                }
            },
        );
        cx.fetch(
            move |c| find(c, &text, with_music),
            move |page: &mut Self, cx, found| {
                // An answer to an older text is stale.
                if page.keyboard.text == query {
                    page.set(found, query);
                    page.look_elsewhere(cx);
                }
            },
        );
    }

    /// Back to the letters, from where Down enters the first row; `false` when already there.
    fn leave_results(&mut self) -> bool {
        let left = std::mem::take(&mut self.in_results);
        if left {
            self.focus.set(0, self.focus.col_of(0));
            self.place_people();
        }
        left
    }

    fn open(&mut self, cx: &mut Cx) {
        let (rows, col, found) = (self.results.rows(), self.focus.col(), &self.results);
        let Some(&(row, _)) = rows.get(self.focus.row()) else { return };
        cx.cmds.push(match row {
            Found::Titles => Cmd::Open(title(found.titles[col].clone())),
            Found::People => {
                let person = &found.people[col];
                Cmd::Open(Box::new(GridPage::set(Set::Person(person.id), person.name.clone())))
            }
            Found::Artists => Cmd::Open(Box::new(ArtistPage::new(found.artists[col].clone()))),
            Found::Albums => Cmd::Open(title(found.albums[col].clone())),
            Found::Songs => Cmd::Song(Queue::new(found.songs.clone(), col)),
            Found::Elsewhere => {
                let hit = &found.elsewhere[col];
                match (hit.standing(), hit.existing_media_id) {
                    (Some(Standing::Askable), _) => return self.start(hit.clone(), cx),
                    (Some(Standing::Held), Some(id)) => {
                        let media = Media { id, title: hit.title.clone(), kind: hit.media_type, ..Media::default() };
                        Cmd::Open(title(media))
                    }
                    _ => return,
                }
            }
        });
    }

    /// The title elsewhere that has focus.
    fn pointed(&self) -> Option<&Hit> {
        let here = self.in_results && self.results.rows().get(self.focus.row()).is_some_and(|r| r.0 == Found::Elsewhere);
        self.results.elsewhere.get(self.focus.col()).filter(|_| here)
    }

    fn waits_for(&self, hit: &Hit) -> bool {
        self.asking.as_ref().is_some_and(|a| a.step == Step::Waiting && a.hit.same(hit))
    }

    fn start(&mut self, hit: Hit, cx: &mut Cx) {
        // A second press while its seasons are on their way.
        if self.waits_for(&hit) {
            return;
        }
        let libraries = elsewhere::takes(&self.libraries, hit.media_type);
        let asking = Asking { hit: hit.clone(), libraries, library: 0, seasons: Vec::new(), first_only: false, step: Step::Waiting };
        self.asking = Some(asking);
        if hit.media_type != Kind::Series {
            return self.choose_library(cx);
        }
        let sent = hit.clone();
        cx.spawn(
            move |c| elsewhere::seasons(c, &sent),
            move |page: &mut Self, cx, seasons| {
                if !page.waits_for(&hit) {
                    return;
                }
                // Gone elsewhere meanwhile: nothing opens over it.
                if cx.id != cx.top || !page.pointed().is_some_and(|h| h.same(&hit)) {
                    page.asking = None;
                    return;
                }
                match (seasons, &mut page.asking) {
                    (Ok(seasons), Some(asking)) => {
                        asking.seasons = seasons;
                        page.choose_library(cx);
                    }
                    (answer, _) => {
                        page.asking = None;
                        cx.cmds.push(if matches!(answer, Err(Error::SignedOut)) { Cmd::SignIn } else { Cmd::ActionFailed });
                    }
                }
            },
        );
    }

    fn choose_library(&mut self, cx: &mut Cx) {
        let Some(asking) = &mut self.asking else { return };
        if asking.libraries.len() < 2 {
            return self.choose_season(cx);
        }
        asking.step = Step::Library;
        let named = |l: &Value| Row { text: l["name"].as_str().unwrap_or_default().into(), ..row() };
        let page = ChoicePage::new(Title::Library, asking.libraries.iter().map(named).collect());
        cx.cmds.push(Cmd::Open(Box::new(page.with_subtitle(asking.hit.named()))));
    }

    fn choose_season(&mut self, cx: &mut Cx) {
        let Some(asking) = &mut self.asking else { return };
        if asking.seasons.len() > 1 {
            asking.step = Step::Season;
            let all = Row { title: Title::AllSeasons, text: asking.seasons.len().to_string().into(), ..row() };
            let page = ChoicePage::new(Title::Seasons, vec![Row { title: Title::FirstSeason, ..row() }, all]);
            cx.cmds.push(Cmd::Open(Box::new(page.with_subtitle(asking.hit.named()))));
        } else if asking.libraries.len() > 1 {
            // Picking the library was the yes.
            self.send(cx);
        } else {
            asking.step = Step::Dialog;
            cx.cmds.push(Cmd::AskRequest { name: asking.hit.named(), series: asking.hit.media_type == Kind::Series });
        }
    }

    fn send(&mut self, cx: &mut Cx) {
        let Some(Asking { hit, libraries, library, seasons, first_only, .. }) = self.asking.take() else { return };
        self.mark(&hit, true);
        let (sent, library) = (hit.clone(), libraries.get(library).cloned());
        let season = seasons.first().copied().filter(|_| first_only);
        cx.spawn(
            move |c| Ok(elsewhere::ask(c, &sent, library.as_ref(), season)),
            move |page: &mut Self, cx, answer| {
                let (told, asked) = elsewhere::outcome(answer.and_then(|a| a));
                page.mark(&hit, asked);
                cx.cmds.push(told);
            },
        );
    }

    fn mark(&mut self, hit: &Hit, asked: bool) {
        self.results.elsewhere.iter_mut().filter(|h| h.same(hit)).for_each(|h| h.mark(asked));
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

    /// The dialog's yes, or the pick on a list opened from here.
    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        let Some(asking) = &mut self.asking else { return };
        match asking.step {
            Step::Library => {
                asking.library = index;
                self.choose_season(cx);
            }
            Step::Season => {
                asking.first_only = index == 0;
                self.send(cx);
            }
            Step::Dialog => self.send(cx),
            Step::Waiting => {}
        }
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
            Key::Up if self.focus.row() == 0 => {
                self.in_results = false;
                self.place_people();
            }
            _ => {
                if self.focus.press(key) {
                    self.place_people();
                    self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
                }
            }
        }
    }

    fn at_top(&self) -> bool {
        !self.in_results || self.focus.row() == 0
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let hides = fliks_core::spoiler::hidden(cx.client.user().as_ref(), false).overview;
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
            let [people, artists, albums, songs, elsewhere] = &mut self.covers;
            let (shelf, height) = match found {
                Found::Titles => {
                    let items = self.results.titles.iter().map(|media| Shown { media, resume: None });
                    self.shelf.hides = hides;
                    self.shelf.draw(images, items, at, focused.then_some(&self.follow), true, size);
                    row.cards = self.shelf.cards.clone().into();
                    row.scroll = self.shelf.scroll;
                    row.caption = self.shelf.caption.clone();
                    rows.push(row);
                    y += HEAD + 300.0 + SPACE + if here { CAPTION } else { 0.0 };
                    continue;
                }
                Found::People => {
                    people.draw(images, CoverKind::Round, self.results.people.iter().map(Thing::from), at, focused, size.0);
                    (people, 10.0 + 200.0 + 48.0)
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
                Found::Elsewhere => {
                    let things = self.results.elsewhere.iter().map(|hit| Thing {
                        title: hit.title.clone(),
                        picture: hit.poster_url.clone(),
                        standing: hit.standing().unwrap_or_default(),
                        ..Thing::default()
                    });
                    elsewhere.draw(images, CoverKind::Poster, things, at, focused, size.0);
                    (elsewhere, 10.0 + 330.0 + 76.0)
                }
            };
            row.covers = shelf.covers.clone().into();
            row.scroll = shelf.scroll;
            rows.push(row);
            y += HEAD + height + SPACE;
        }
        let heard = self.answered == self.keyboard.text && self.peopled == self.answered && !self.looking;
        data.set_none(rows.is_empty() && !self.answered.is_empty() && heard);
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

    fn person(name: &str) -> Person {
        serde_json::from_value(serde_json::json!({"id": 1, "name": name})).unwrap()
    }

    #[test]
    fn actors_and_directors_alternate_once_each() {
        let named = |id, trade: &str| Person { id, departments: vec![trade.into()], ..person("p") };
        let acting = vec![named(1, "Acting"), named(2, "Acting"), named(4, "Writing")];
        let all = merged(acting, vec![named(3, "Directing"), named(2, "Acting")]);
        assert_eq!(all.iter().map(|p| p.id).collect::<Vec<_>>(), [1, 3, 2]);
    }

    #[test]
    fn people_stay_when_their_query_is_asked_again() {
        let mut page = SearchPage::new();
        page.set(Results::default(), "mat".into());
        page.late = Some(("mat".into(), vec![person("p")]));
        page.place_people();
        page.set(Results::default(), "mat".into());
        assert_eq!(page.results.people.len(), 1);
    }

    #[test]
    fn late_people_never_move_the_focused_row() {
        let artist = serde_json::from_value(serde_json::json!({"id": 2, "name": "b", "avatarUrl": null})).unwrap();
        let mut page = SearchPage::new();
        let results = Results { titles: vec![Media::default(); 3], artists: vec![artist], ..Results::default() };
        page.set(results, "a".into());
        page.in_results = true;
        page.focus.set(1, 0);
        page.late = Some(("a".into(), vec![person("p")]));
        page.place_people();
        assert!(page.results.people.is_empty(), "they would push the artists down");
        page.focus.set(0, 2);
        page.place_people();
        assert_eq!((page.results.people.len(), page.focus.row(), page.focus.col()), (1, 0, 2));
    }

    #[test]
    fn the_titles_elsewhere_never_move_the_focus() {
        let mut page = SearchPage::new();
        page.set(Results { titles: vec![Media::default(); 3], ..Results::default() }, "a".into());
        page.in_results = true;
        page.focus.set(0, 2);
        page.set_elsewhere(vec![Hit::default()]);
        assert_eq!((page.focus.row(), page.focus.col()), (0, 2));
        assert_eq!(page.results.rows().last().map(|r| r.0), Some(Found::Elsewhere));
        page.set(Results { titles: vec![Media::default(); elsewhere::FEW], ..Results::default() }, "a".into());
        assert!(page.results.elsewhere.is_empty(), "the library has enough now");
    }

    #[test]
    fn what_there_is_to_pick_is_listed_before_the_dialog() {
        let mut cx = Cx::test();
        let mut page = SearchPage::new();
        let film: Hit = serde_json::from_value(serde_json::json!({"mediaType": "movie", "title": "Sintel"})).unwrap();
        let library = |id| serde_json::json!({"id": id, "name": "Films", "mediaTypes": ["movie", "series"]});
        page.libraries = vec![library(1)];
        page.start(film.clone(), &mut cx);
        assert!(matches!(cx.cmds.pop(), Some(Cmd::AskRequest { .. })), "one library: the dialog");
        page.libraries = vec![library(1), library(2)];
        page.start(film, &mut cx);
        assert!(matches!(cx.cmds.pop(), Some(Cmd::Open(_))), "two: which one");
        page.chosen(1, &mut cx);
        assert!(page.asking.is_none(), "that pick was the yes");
        page.libraries = vec![library(1)];
        page.start(serde_json::from_value(serde_json::json!({"mediaType": "series"})).unwrap(), &mut cx);
        assert!(cx.cmds.is_empty(), "the seasons come first");
        page.asking.as_mut().unwrap().seasons = vec![1, 2];
        page.choose_library(&mut cx);
        assert!(matches!(cx.cmds.pop(), Some(Cmd::Open(_))), "the first season or all");
    }

    #[test]
    fn people_wait_for_the_films_of_their_query() {
        let mut page = SearchPage::new();
        page.late = Some(("ab".into(), vec![person("p")]));
        page.set(Results::default(), "a".into());
        assert!(page.results.people.is_empty());
        page.set(Results::default(), "ab".into());
        assert_eq!(page.results.people.len(), 1);
    }

    #[test]
    fn people_come_after_the_films_and_before_the_music() {
        let results = Results {
            titles: vec![Media::default()],
            people: vec![person("a")],
            artists: vec![serde_json::from_value(serde_json::json!({"id": 2, "name": "b", "avatarUrl": null})).unwrap()],
            ..Results::default()
        };
        let rows: Vec<Found> = results.rows().into_iter().map(|r| r.0).collect();
        assert_eq!(rows, [Found::Titles, Found::People, Found::Artists]);
    }
}
