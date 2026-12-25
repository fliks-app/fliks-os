use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use fliks_core::api::{Client, Error, MUSIC, Result, User, VIDEOS};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{ContinueItem, Kind, Library, List, Media};
use fliks_core::spoiler;
use fliks_screen::mpv::redact;
use fliks_system::webos::TvApp;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::player::Target;
use super::title_state::unresume;
use super::{Cmd, Cx, HostPage, Page, Section, title};
use crate::covers::{CoverShelf, Thing};
use crate::draw::{self, sync};
use crate::images::Spec;
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, CoverKind, HomeData, HomeRow, Screen};

/// Where the rows start, under the title on top and once it has left.
const LOW: f32 = 670.0;
/// A row: its heading, its posters, what is under the focused one, the space before the next.
const HEAD: f32 = 60.0;
const POSTERS: f32 = 300.0;
const CAPTION: f32 = 104.0;
const SPACE: f32 = 70.0;

struct Item {
    media: Media,
    resume: Option<Resumed>,
}

/// Where a "continue watching" title was left.
struct Resumed {
    episode: Option<i64>,
    file: Option<i64>,
    label: String,
    minutes: i32,
    progress: f32,
    seconds: f64,
}

struct Row {
    key: RowKey,
    /// 0: continue watching, 1: recently added, 2: a library, 3: recently listened, 4: the albums of a library that has more, 5: `apps`.
    kind: i32,
    name: String,
    items: Vec<Item>,
    /// Of the TV; such a row has no items.
    apps: Vec<TvApp>,
}

impl Row {
    fn new(key: RowKey, kind: i32, name: &str, items: Vec<Item>) -> Self {
        Self { key, kind, name: name.into(), items, apps: Vec::new() }
    }

    fn len(&self) -> usize {
        self.items.len() + self.apps.len()
    }

    /// A row holds albums, or films and shows, never both.
    fn albums(&self) -> bool {
        self.items.first().is_some_and(|i| i.media.kind == Kind::Album)
    }

    /// Square pictures, with no caption under the row.
    fn squares(&self) -> bool {
        self.albums() || !self.apps.is_empty()
    }
}

/// Which row this is, from one read to the next: what it holds, and its library or 0.
type RowKey = (Source, i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Started,
    Recent,
    Played,
    Videos,
    Albums,
    Apps,
}

/// What the page asks first; a row that could not be read is `None`.
struct Head {
    started: Option<Vec<Item>>,
    recent: Option<Vec<Item>>,
    libraries: Vec<Library>,
}

const RECENT: &str = "/api/media/recently-added?mode=file&limit=20&excludeWatched=true";

pub struct HomePage {
    /// The rows in their places, and what each holds once the server has answered for it.
    keys: Vec<RowKey>,
    parts: Vec<Option<Rc<Row>>>,
    /// Those shown: the answered ones above the first still awaited, less the empty.
    rows: Vec<Rc<Row>>,
    focus: Focus,
    /// Focus is on the title on top, on this button.
    on_top: bool,
    button: usize,
    loaded: bool,
    follow: Follow,
    /// The title asked about leaving "Continue watching".
    leaving: Option<i64>,
    /// Why a row of this read is missing.
    unread: Option<Error>,
    /// Full records of "continue watching" titles, and those being asked for.
    details: HashMap<i64, Media>,
    asked: HashSet<i64>,
    model: Rc<VecModel<HomeRow>>,
    shelves: Vec<Shelf>,
    covers: Vec<CoverShelf>,
}

impl HomePage {
    pub fn new() -> Self {
        Self {
            keys: Vec::new(),
            parts: Vec::new(),
            rows: Vec::new(),
            focus: Focus::new(&[], Vertical::Remember),
            on_top: true,
            button: 0,
            loaded: false,
            follow: Follow::default(),
            leaving: None,
            unread: None,
            details: HashMap::new(),
            asked: HashSet::new(),
            model: Rc::default(),
            shelves: Vec::new(),
            covers: Vec::new(),
        }
    }

    fn set(&mut self, cx: &mut Cx, head: Head) {
        let old = std::mem::take(&mut self.parts);
        let kept = |key| old.iter().flatten().find(|r| r.key == key && !r.items.is_empty()).cloned();
        if head.started.is_none() || head.recent.is_none() {
            cx.cmds.push(Cmd::Partial);
        }
        self.unread = None;
        let first = |key, kind, items: Option<Vec<Item>>| {
            let new = items.map(|items| Rc::new(Row::new(key, kind, "", items)));
            (key, Some(new.or_else(|| kept(key)).unwrap_or_else(|| empty(key))))
        };
        let mut parts = vec![first((Source::Started, 0), 0, head.started), first((Source::Recent, 0), 1, head.recent)];
        // Read again, a new row does not hide those under it while it is awaited.
        let awaited = |key| (key, kept(key).or_else(|| self.loaded.then(|| empty(key))));
        if head.libraries.iter().any(|l| has(l, &[Kind::Album])) {
            parts.push(awaited((Source::Played, 0)));
            cx.spawn(played, |page: &mut Self, cx, answer| page.answered(cx, &[(Source::Played, 0)], answer));
        }
        for library in &head.libraries {
            let id = library.id;
            let keys: Vec<RowKey> = [(Source::Videos, &[Kind::Movie, Kind::Series][..]), (Source::Albums, &[Kind::Album][..])]
                .into_iter()
                .filter(|(_, kinds)| has(library, kinds))
                .map(|(source, _)| (source, id))
                .collect();
            parts.extend(keys.iter().map(|&key| awaited(key)));
            let library = library.clone();
            cx.spawn(move |c| library_rows(c, &library), move |page: &mut Self, cx, answer| page.answered(cx, &keys, answer));
        }
        (self.keys, self.parts) = parts.into_iter().unzip();
        cx.libraries = head.libraries;
        self.lay(cx);
    }

    /// The rows of one call, `keys` being those it was asked for.
    fn answered(&mut self, cx: &mut Cx, keys: &[RowKey], answer: Result<Vec<Row>>) {
        match answer {
            Ok(rows) => {
                // A library gone since it was asked has no place left.
                for row in rows {
                    if let Some(at) = self.keys.iter().position(|&k| k == row.key) {
                        self.parts[at] = Some(Rc::new(row));
                    }
                }
            }
            Err(Error::SignedOut) => return cx.cmds.push(Cmd::SignIn),
            Err(e) => {
                eprintln!("home row not read: {}", redact(&format!("{e:?}")));
                for &key in keys {
                    if let Some(at) = self.keys.iter().position(|&k| k == key) {
                        self.parts[at].get_or_insert_with(|| empty(key));
                    }
                }
                self.unread = Some(e);
                cx.cmds.push(Cmd::Partial);
            }
        }
        self.lay(cx);
        // Nothing at all to show, and not because there is nothing: the failure page.
        if self.rows.is_empty()
            && self.parts.iter().all(Option::is_some)
            && let Some(e) = self.unread.take()
        {
            self.loaded = false;
            cx.fetch(move |_| Err::<(), _>(e), |_: &mut Self, _, _| {});
        }
    }

    /// Shows what has answered, without moving the focus off its card.
    fn lay(&mut self, cx: &mut Cx) {
        let rows = self.parts.iter().map_while(Option::clone).filter(|r| !r.items.is_empty()).collect();
        let rows = with_apps(rows, &cx.prefs.settings.tv_apps.shown);
        self.focus = refocus(&self.rows, &self.focus, &rows);
        self.rows = rows;
        self.loaded = !self.rows.is_empty() || self.parts.iter().all(Option::is_some);
        if self.on_top {
            self.focus.set(0, 0);
        }
        self.on_top |= self.rows.is_empty();
        self.settle(cx);
    }

    fn item(&self, (row, col): (usize, usize)) -> Option<&Item> {
        self.rows.get(row)?.items.get(col)
    }

    fn app(&self) -> Option<&TvApp> {
        self.rows.get(self.focus.row())?.apps.get(self.focus.col()).filter(|_| !self.on_top)
    }

    fn at(&self) -> (usize, usize) {
        if self.on_top { (0, 0) } else { (self.focus.row(), self.focus.col()) }
    }

    fn media<'a>(&'a self, item: &'a Item) -> &'a Media {
        self.details.get(&item.media.id).unwrap_or(&item.media)
    }

    /// Focus has rested: asks for what is missing about the card and its neighbours.
    fn settle(&mut self, cx: &mut Cx) {
        self.follow.settle();
        for id in around(self.at()).filter_map(|at| self.item(at)).filter(|i| i.resume.is_some()).map(|i| i.media.id).collect::<Vec<_>>() {
            if self.details.contains_key(&id) || !self.asked.insert(id) {
                continue;
            }
            cx.spawn(
                move |c| c.get::<Media>(&format!("/api/media/{id}")),
                move |page: &mut Self, _, answer| {
                    page.asked.remove(&id);
                    if let Ok(media) = answer {
                        page.details.insert(id, media);
                    }
                },
            );
        }
    }

    /// A show has nothing to play before one of its episodes is chosen.
    fn playable(item: &Item) -> bool {
        item.resume.is_some() || item.media.kind == Kind::Movie
    }

    fn play(&self, cx: &mut Cx) {
        if let Some(item) = self.item(self.at()).filter(|i| Self::playable(i)) {
            let episode = item.resume.as_ref().and_then(|r| r.episode);
            cx.cmds.push(Cmd::Play(Target { media: item.media.id, episode }));
        }
    }

    fn open(&self, cx: &mut Cx) {
        if let Some(item) = self.item(self.at()) {
            cx.cmds.push(Cmd::Open(title(self.media(item).clone())));
        }
    }

    /// The focused card of "Continue watching", which can leave that row.
    fn removable(&self) -> Option<i64> {
        self.item(self.at()).filter(|i| !self.on_top && i.resume.is_some()).map(|i| i.media.id)
    }

    /// The title on top is the first card.
    fn go_top(&mut self) {
        self.focus.set(0, 0);
        self.on_top = true;
    }

    /// The first button of the title on top: "Play" is not there when nothing plays.
    fn first_button(&self) -> usize {
        usize::from(!self.item((0, 0)).is_some_and(Self::playable))
    }

    fn top_key(&mut self, key: Key, cx: &mut Cx) {
        let first = self.first_button();
        self.button = self.button.max(first);
        match key {
            Key::Left => self.button = first,
            Key::Right => self.button = 1,
            Key::Up => cx.cmds.push(Cmd::OpenBar),
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Down if !self.rows.is_empty() => {
                self.on_top = false;
                self.follow.moved(cx, Self::settle);
            }
            Key::Ok if self.rows.is_empty() => {
                if self.loaded && empty_home(cx.client.user().as_ref(), cx.client.server().as_deref()).1 {
                    cx.cmds.push(Cmd::Open(Box::new(HostPage::from_settings())));
                }
            }
            Key::Ok if self.button == 0 => self.play(cx),
            Key::Ok => self.open(cx),
            Key::PlayPause => self.play(cx),
            _ => {}
        }
    }
}

impl Page for HomePage {
    fn screen(&self) -> Screen {
        Screen::Home
    }

    fn ready(&self) -> bool {
        self.loaded
    }

    fn section(&self) -> Option<Section> {
        Some(Section::Home)
    }

    fn load(&mut self, cx: &mut Cx) {
        let done = |page: &mut Self, cx: &mut Cx, data| page.set(cx, data);
        if self.loaded { cx.extra(head, done) } else { cx.fetch(head, done) }
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
        let shown = self.rows.iter().find(|r| r.key.0 == Source::Apps).map_or(&[][..], |r| &r.apps);
        if self.loaded && shown != cx.prefs.settings.tv_apps.shown {
            self.lay(cx);
        }
    }

    fn plays(&self) -> bool {
        self.item(self.at()).is_some_and(Self::playable)
    }

    fn likely_file(&self, target: Target) -> Option<i64> {
        let item = self.item(self.at()).filter(|i| i.media.id == target.media)?;
        item.resume.as_ref().filter(|r| r.episode == target.episode)?.file
    }

    fn menu(&mut self, cx: &mut Cx) -> bool {
        self.leaving = self.removable();
        let asked = self.leaving.and(self.item(self.at()));
        cx.cmds.extend(asked.map(|i| Cmd::AskUnresume { name: i.media.title.clone(), series: i.media.kind == Kind::Series }));
        self.leaving.is_some()
    }

    fn chosen(&mut self, _index: usize, cx: &mut Cx) {
        if let Some(id) = self.leaving.take() {
            unresume(cx, id, |page: &mut Self, cx| page.load(cx));
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if self.on_top {
            return self.top_key(key, cx);
        }
        match key {
            Key::Ok if self.app().is_some() => cx.cmds.extend(self.app().map(|a| Cmd::TvApp(a.id.clone()))),
            Key::Ok => self.open(cx),
            Key::PlayPause => self.play(cx),
            Key::Back => self.go_top(),
            Key::Up if self.focus.row() == 0 => self.go_top(),
            _ => {
                if self.focus.press(key) {
                    self.follow.moved(cx, Self::settle);
                }
            }
        }
    }

    fn at_top(&self) -> bool {
        self.on_top
    }

    fn picture(&self, size: (f32, f32)) -> Option<Spec> {
        let media = &self.item((0, 0)).filter(|_| self.on_top)?.media;
        draw::backdrop(media, size).or_else(|| media.cover().filter(|_| media.kind == Kind::Album).map(|url| draw::glow(url)))
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<HomeData>();
        data.set_loaded(self.loaded);
        data.set_empty(self.loaded && self.rows.is_empty());
        let (admin, hosted) = empty_home(cx.client.user().as_ref(), cx.client.server().as_deref());
        data.set_admin(admin);
        data.set_hosted(hosted);
        data.set_focused(cx.focused);
        let row = self.focus.row();
        let size = cx.size();
        // What is in "Continue watching" was not seen.
        let hidden = spoiler::hidden(cx.client.user().as_ref(), false);
        let images = &mut cx.images;

        if let Some(item) = self.item((0, 0)) {
            let media = self.media(item);
            data.set_meta(draw::meta(images, media, hidden.overview, media.watched));
            data.set_playable(Self::playable(item));
            data.set_resume_seconds(item.resume.as_ref().map_or(0, |r| r.seconds as i32));
        }
        data.set_on_top(self.on_top && !self.rows.is_empty());
        data.set_button(if self.on_top && cx.focused { self.button.max(self.first_button()) as i32 } else { -1 });

        let mut shelves = std::mem::take(&mut self.shelves);
        shelves.resize_with(self.rows.len(), Shelf::default);
        let mut tops = Vec::with_capacity(self.rows.len());
        let mut y = 0.0;
        self.covers.resize_with(self.rows.len(), CoverShelf::default);
        for (r, (line, shelf)) in self.rows.iter().zip(&mut shelves).enumerate() {
            let here = !self.on_top && r == row;
            tops.push(y);
            y += HEAD + POSTERS + SPACE + if here && !line.squares() { CAPTION } else { 0.0 };
            let near = r <= row + 2 && r + 1 >= row;
            if line.squares() {
                let things = line.items.iter().map(|item| Thing::from(&item.media)).chain(line.apps.iter().map(Thing::from));
                let things = things.map(|thing| Thing { picture: thing.picture.filter(|_| near), ..thing }).collect::<Vec<_>>();
                let things = things.into_iter();
                self.covers[r].draw(images, CoverKind::Cover, things, self.focus.col_of(r), here && cx.focused, size.0);
                continue;
            }
            sync(&self.covers[r].covers, Vec::new());
            let items = line.items.iter().map(|item| Shown {
                media: self.media(item),
                resume: item.resume.as_ref().map(|r| (resume_label(&r.label, hidden.title), r.minutes, r.progress)),
            });
            let follow = (here && cx.focused).then_some(&self.follow);
            shelf.hides = hidden.overview;
            shelf.draw(images, items, self.focus.col_of(r), follow, near, size);
        }
        let from = if self.on_top { LOW } else { cx.high() - tops.get(row).copied().unwrap_or(0.0) };
        let rows = self.rows.iter().zip(shelves.iter().zip(&self.covers)).enumerate().map(|(r, (line, (shelf, covers)))| HomeRow {
            kind: line.kind,
            name: line.name.as_str().into(),
            cards: ModelRc::from(shelf.cards.clone()),
            covers: covers.covers.clone().into(),
            scroll: if line.squares() { covers.scroll } else { shelf.scroll },
            y: from + tops[r],
            shown: r >= row && r <= row + 2,
            dim: !self.on_top && r != row,
            caption: shelf.caption.clone(),
        });
        sync(&self.model, rows.collect());
        self.shelves = shelves;
        data.set_rows(self.model.clone().into());
    }
}

/// Of an empty home: whether this account adds films, and whether this box's own server shows it how.
fn empty_home(user: Option<&User>, server: Option<&str>) -> (bool, bool) {
    let admin = user.is_some_and(|user| user.admin);
    (admin, admin && server == Some(fliks_system::hosting::URL))
}

/// The cards on each side of one, then itself.
fn around((row, col): (usize, usize)) -> impl Iterator<Item = (usize, usize)> {
    col.checked_sub(1).into_iter().chain([col + 1, col]).map(move |col| (row, col))
}

/// Each row stays on its card, and the focused row stays focused, wherever they now are.
fn refocus(old: &[Rc<Row>], focus: &Focus, new: &[Rc<Row>]) -> Focus {
    let mut next = Focus::new(&new.iter().map(|r| r.len()).collect::<Vec<_>>(), Vertical::Remember);
    let mut here = None;
    for (r, row) in new.iter().enumerate() {
        let Some(was) = old.iter().position(|o| o.key == row.key) else { continue };
        let col = focus.col_of(was);
        let id = old[was].items.get(col).map(|i| i.media.id);
        let col = row.items.iter().position(|i| Some(i.media.id) == id).unwrap_or(col);
        next.set(r, col);
        if was == focus.row() {
            here = Some(r);
        }
    }
    // `set` also moves the focus to the row: the focused one comes last.
    let row = here.unwrap_or(focus.row().min(new.len().saturating_sub(1)));
    next.set(row, next.col_of(row));
    next
}

/// The TV's apps go second: the title on top is that of the first row.
fn with_apps(mut rows: Vec<Rc<Row>>, apps: &[TvApp]) -> Vec<Rc<Row>> {
    if !rows.is_empty() && !apps.is_empty() {
        rows.insert(1, Rc::new(Row { apps: apps.to_vec(), ..Row::new((Source::Apps, 0), 5, "", Vec::new()) }));
    }
    rows
}

fn empty(key: RowKey) -> Rc<Row> {
    Rc::new(Row::new(key, 2, "", Vec::new()))
}

fn has(library: &Library, kinds: &[Kind]) -> bool {
    library.media_types.iter().any(|k| kinds.contains(k))
}

fn plain(list: Vec<Media>) -> Vec<Item> {
    list.into_iter().filter(|m| m.kind.supported()).map(|media| Item { media, resume: None }).collect()
}

fn recent(c: &Client, kinds: &str, of: &str) -> Result<Vec<Item>> {
    Ok(plain(c.get_of::<List<Media>>(kinds, &format!("{RECENT}{of}"))?.0))
}

fn played(c: &Client) -> Result<Vec<Row>> {
    let items = plain(c.get::<List<Media>>("/api/playback/recently-played?limit=20")?.0);
    Ok(vec![Row::new((Source::Played, 0), 3, "", items)])
}

/// Each kind asked apart: twenty new albums would leave no room for the films.
fn library_rows(c: &Client, library: &Library) -> Result<Vec<Row>> {
    let of = format!("&libraryId={}", library.id);
    let row = |source, kind, items| Row::new((source, library.id), kind, &library.name, items);
    let videos = if has(library, &[Kind::Movie, Kind::Series]) { recent(c, VIDEOS, &of)? } else { Vec::new() };
    let albums = if has(library, &[Kind::Album]) { recent(c, MUSIC, &of)? } else { Vec::new() };
    let kind = if videos.is_empty() { 2 } else { 4 };
    Ok(vec![row(Source::Videos, 2, videos), row(Source::Albums, kind, albums)])
}

fn resume_label(label: &str, hide_title: bool) -> &str {
    if hide_title { spoiler::number_only(label) } else { label }
}

fn started(list: Vec<ContinueItem>) -> Vec<Item> {
    let started = list.into_iter().filter(|i| i.media_type.supported()).map(|i| {
        let media = Media {
            id: i.media_id,
            title: i.media_title,
            kind: i.media_type,
            poster_url: i.poster_url,
            fanart_url: i.fanart_url,
            ..Media::default()
        };
        let resume = Resumed {
            episode: i.episode_id,
            file: i.media_file_id,
            label: i.episode_label.unwrap_or_default(),
            minutes: draw::minutes(i.duration_seconds - i.position_seconds),
            progress: if i.duration_seconds > 0.0 { (i.position_seconds / i.duration_seconds) as f32 } else { 0.0 },
            seconds: i.position_seconds,
        };
        Item { media, resume: Some(resume) }
    });
    started.collect()
}

/// One of the two rows may be missing, not both: the page would open on nothing.
fn first_rows<A, B>(started: Result<A>, recent: Result<B>) -> Result<(Option<A>, Option<B>)> {
    match (started, recent) {
        (Err(e), Err(_)) => Err(e),
        (started, recent) => Ok((started.ok(), recent.ok())),
    }
}

/// The three first calls, together: only the list of libraries is needed.
fn head(c: &Client) -> Result<Head> {
    std::thread::scope(|s| {
        // Each time: the name in the top bar, and a choice about spoilers made elsewhere.
        s.spawn(|| c.identify());
        let resumed = s.spawn(|| c.get::<List<ContinueItem>>("/api/playback/continue-watching"));
        let added = s.spawn(|| recent(c, VIDEOS, ""));
        let mut libraries = c.get::<List<Library>>("/api/libraries/mine")?.0;
        libraries.retain(|l| l.media_types.iter().any(|k| k.supported()));
        let (resumed, added) = first_rows(resumed.join().expect("row"), added.join().expect("row"))?;
        Ok(Head { started: resumed.map(|l| started(l.0)), recent: added, libraries })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_home_asks_only_an_administrator_to_add_films() {
        let user = |admin| User { admin, ..serde_json::from_str(r#"{"id":1,"username":"a","avatar":null}"#).unwrap() };
        let own = Some(fliks_system::hosting::URL);
        assert_eq!(empty_home(Some(&user(true)), own), (true, true));
        assert_eq!(empty_home(Some(&user(true)), Some("http://elsewhere")), (true, false));
        assert_eq!(empty_home(Some(&user(false)), own), (false, false));
    }
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn continue_watching_keeps_the_number_of_a_hidden_title() {
        assert_eq!(resume_label("S01E03 - The traitor", true), "S01E03");
        assert_eq!(resume_label("S01E03 - The traitor", false), "S01E03 - The traitor");
    }

    #[test]
    fn a_show_not_started_has_no_play_button() {
        let mut page = HomePage::new();
        let media = Media { kind: Kind::Series, ..Media::default() };
        page.rows = vec![row(plain(vec![media]))];
        assert_eq!(page.first_button(), 1);
        page.rows = vec![row(plain(vec![Media { kind: Kind::Movie, ..Media::default() }]))];
        assert_eq!(page.first_button(), 0);
    }

    fn row(items: Vec<Item>) -> Rc<Row> {
        Rc::new(Row::new((Source::Recent, 0), 1, "", items))
    }

    #[test]
    fn only_a_started_card_in_the_rows_can_be_removed() {
        let resumed = Item {
            resume: Some(Resumed { episode: None, file: None, label: String::new(), minutes: 1, progress: 0.5, seconds: 1.0 }),
            ..plain(vec![Media { id: 4, kind: Kind::Movie, ..Media::default() }]).remove(0)
        };
        let mut page = HomePage::new();
        page.rows = vec![row(vec![resumed]), row(plain(vec![Media { id: 5, kind: Kind::Movie, ..Media::default() }]))];
        page.focus = Focus::new(&[1, 1], Vertical::Remember);
        assert_eq!(page.removable(), None, "the title on top keeps Menu for the bar");
        page.on_top = false;
        assert_eq!(page.removable(), Some(4));
        page.focus.set(1, 0);
        assert_eq!(page.removable(), None);
    }

    #[test]
    fn the_page_fails_only_without_both_first_rows() {
        let fail = || Err::<(), _>(Error::Status(500));
        assert!(first_rows(fail(), fail()).is_err());
        assert_eq!(first_rows(fail(), Ok(1)).unwrap(), (None, Some(1)));
    }

    #[test]
    fn the_focus_follows_its_card_when_the_rows_change() {
        let cards = |ids: &[i64]| plain(ids.iter().map(|&id| Media { id, kind: Kind::Movie, ..Media::default() }).collect());
        let started = |ids| Rc::new(Row::new((Source::Started, 0), 0, "", cards(ids)));
        let old = [row(cards(&[1, 2, 3]))];
        let mut focus = Focus::new(&[3], Vertical::Remember);
        focus.set(0, 2);
        // "Continue watching" appears above, and a new title comes first.
        let next = refocus(&old, &focus, &[started(&[3]), row(cards(&[9, 1, 2, 3]))]);
        assert_eq!((next.row(), next.col()), (1, 3));
        // The card is gone: the same place.
        let next = refocus(&old, &focus, &[row(cards(&[1, 2, 4, 5]))]);
        assert_eq!((next.row(), next.col()), (0, 2));
    }

    #[test]
    fn the_apps_of_the_tv_come_second_and_never_alone() {
        let films = |id| row(plain(vec![Media { id, kind: Kind::Movie, ..Media::default() }]));
        let app = |id: &str| TvApp { id: id.into(), ..TvApp::default() };
        assert!(with_apps(Vec::new(), &[app("a")]).is_empty(), "the title on top needs a film");
        assert_eq!(with_apps(vec![films(1)], &[]).len(), 1);
        let mut page = HomePage::new();
        page.rows = with_apps(vec![films(1), films(2)], &[app("a"), app("b")]);
        page.focus = refocus(&[], &page.focus, &page.rows);
        assert_eq!(page.app(), None);
        page.on_top = false;
        page.focus.set(1, 1);
        assert_eq!(page.app(), Some(&app("b")));
        assert!(!page.plays() && page.removable().is_none());
        // One less: the focus stays in the row.
        let next = refocus(&page.rows, &page.focus, &with_apps(vec![films(1), films(2)], &[app("a")]));
        assert_eq!((next.row(), next.col()), (1, 0));
    }

    /// A server with one film older than twenty albums, in one library.
    fn server() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let head: Vec<String> = BufReader::new(&stream).lines().map_while(|l| l.ok().filter(|l| !l.is_empty())).collect();
                let knows = |kind: &str| head.iter().any(|l| l.to_ascii_lowercase().starts_with("x-fliks-kinds") && l.contains(kind));
                let albums = (2..22).map(|id| serde_json::json!({"id": id, "title": "Album", "type": "album"})).filter(|_| knows("album"));
                let film = knows("movie").then(|| serde_json::json!({"id": 1, "title": "Film", "type": "movie"}));
                let body = match head[0].split([' ', '?']).nth(1).unwrap() {
                    "/api/media/recently-added" => albums.chain(film).take(20).collect(),
                    "/api/libraries/mine" => serde_json::json!([{"id": 3, "name": "Mixed", "mediaTypes": ["movie", "album"]}]),
                    _ => serde_json::json!([]),
                }
                .to_string();
                write!(stream, "HTTP/1.1 200 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        base
    }

    #[test]
    fn new_albums_do_not_hide_the_films() {
        let dir = std::env::temp_dir().join(format!("fliks-tv-{}-home", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let session = serde_json::json!({"server": server(), "tokens": {"accessToken": "a", "refreshToken": "r"}});
        std::fs::write(dir.join("session.json"), session.to_string()).unwrap();
        let client = Client::open(dir.join("session.json")).unwrap();
        let head = head(&client).unwrap();
        let rows = library_rows(&client, &head.libraries[0]).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(head.recent.unwrap()[0].media.id, 1);
        let rows: Vec<_> = rows.iter().map(|r| (r.kind, r.items.len(), r.items[0].media.id)).collect();
        assert_eq!(rows, [(2, 1, 1), (4, 20, 2)]);
    }
}
