mod edit;
mod layout;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use fliks_core::api::{Client, Error, MUSIC, Result, User, VIDEOS, ZoneEntry};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::livetv;
use fliks_core::models::{ContinueItem, Entry as ListRow, Kind, Library, List, Media};
use fliks_core::music::Playlist;
use fliks_core::spoken;
use fliks_core::{spoiler, watch_queue};
use fliks_screen::mpv::redact;
use fliks_system::tvs::{Offer, TvApp};
use serde::Deserialize;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::player::{Queued, Target};
use super::title_state::unresume;
use super::{Cmd, Cx, HostPage, Page, Section, title};
use crate::covers::{CoverShelf, Thing};
use crate::draw::{self, sync};
use crate::home_copy::{self, Answers, Reader};
use crate::images::Spec;
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, CoverKind, HomeData, HomeRow, Screen};
use edit::Mode;
pub use layout::Saving;

/// Where the rows start, under the title on top and once it has left.
const LOW: f32 = 670.0;
/// A row: its heading, its posters, what is under the focused one, the space before the next.
const HEAD: f32 = 60.0;
const POSTERS: f32 = 300.0;
const CAPTION: f32 = 104.0;
const SPACE: f32 = 70.0;
/// A zone with nothing in it, while arranging.
const EMPTY: f32 = 180.0;
/// Left to the pictures on screen to arrive before the copy is written.
const PICTURES_IN: Duration = Duration::from_secs(5);
/// Cards of the first row whose picture goes into the copy.
const SEEN: usize = 10;

struct Item {
    media: Media,
    resume: Option<Resumed>,
    /// Set on a card of the queue.
    queued: Option<InQueue>,
    /// Of whoever proposed it: their name, then what they wrote.
    words: Option<String>,
    /// Those proposals' ids, for "Remove".
    proposals: Vec<i64>,
}

impl Item {
    fn new(media: Media) -> Self {
        Self { media, resume: None, queued: None, words: None, proposals: Vec::new() }
    }

    /// Tells a card from its neighbours: the queue may hold several episodes of one show.
    fn id(&self) -> (i64, Option<i64>) {
        (self.media.id, self.queued.as_ref().and_then(|q| q.episode))
    }

    /// What the title on top or the card's line lacks: the title's own answer is asked.
    fn lacks_hero(&self) -> bool {
        self.words.is_some() || self.resume.as_ref().is_some_and(|r| !r.told)
    }
}

/// Where a "continue watching" title was left.
struct Resumed {
    episode: Option<i64>,
    file: Option<i64>,
    label: String,
    minutes: i32,
    progress: f32,
    seconds: f64,
    /// The entry already says all the top of the page shows.
    told: bool,
}

/// What a row of the queue plays, and says under its card.
struct InQueue {
    episode: Option<i64>,
    /// "S01E03 - Title", empty for a film.
    label: String,
    progress: f32,
}

struct Row {
    key: RowKey,
    /// 0: continue watching, 1: recently added, 2: a library, 3: recently listened, 4: the albums of a library that has more, 5: `apps`, 6: proposed by `name`, 7: the queue, 8: channels in `apps`.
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
        self.items.first().is_some_and(|i| i.media.kind.square())
    }

    /// Square pictures, with no caption under the row.
    fn squares(&self) -> bool {
        self.albums() || !self.apps.is_empty()
    }
}

/// Which row this is, from one read to the next: what it holds, and its library or 0.
type RowKey = (Source, i64);

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Source {
    Started,
    Queue,
    Proposed,
    Recent,
    Played,
    Videos,
    Albums,
    Spoken,
    Apps,
    Channels,
}

/// What the page asks first; a row that could not be read is `None`.
struct Head {
    started: Option<Vec<Item>>,
    /// Who proposed, and what.
    proposed: Option<(String, Vec<Item>)>,
    recent: Option<Vec<Item>>,
    libraries: Vec<Library>,
}

/// What is asked once the libraries are known.
enum Part {
    Queue,
    Played,
    Library(Library),
}

impl Part {
    fn rows(&self, from: &Reader) -> Result<Vec<Row>> {
        match self {
            Self::Queue => queue_row(from),
            Self::Played => played(from),
            Self::Library(library) => library_rows(from, library),
        }
    }
}

const RECENT: &str = "/api/media/recently-added?mode=file&limit=20&excludeWatched=true";

/// A title that can be taken off its row.
#[derive(Debug, PartialEq)]
enum Leaving {
    Started(i64),
    /// The proposals that put it there.
    Proposed(Vec<i64>),
}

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
    /// What is shown came from the card, the server not having answered.
    from_card: bool,
    /// The card was looked at.
    restored: bool,
    /// The answers of the last read, the parts still awaited, and whether all of it answered.
    answers: Arc<Answers>,
    asking: usize,
    whole: bool,
    /// The account in use when the read was asked for.
    turn: u64,
    follow: Follow,
    /// What the dialog asks to take off its row.
    leaving: Option<Leaving>,
    /// Why a row of this read is missing.
    unread: Option<Error>,
    /// Full records of "continue watching" titles, and those being asked for.
    details: HashMap<i64, Media>,
    asked: HashSet<i64>,
    model: Rc<VecModel<HomeRow>>,
    shelves: HashMap<RowKey, (Shelf, CoverShelf)>,
    mode: Mode,
    /// The layout while a zone is held, saved when it is dropped.
    held: Option<Vec<ZoneEntry>>,
    /// The rows of the model in its order, which never changes: each keeps its element as it moves.
    slots: Vec<RowKey>,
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
            from_card: false,
            restored: false,
            answers: Arc::default(),
            asking: 0,
            turn: 0,
            whole: false,
            follow: Follow::default(),
            leaving: None,
            unread: None,
            details: HashMap::new(),
            asked: HashSet::new(),
            model: Rc::default(),
            shelves: HashMap::new(),
            mode: Mode::Browse,
            held: None,
            slots: Vec::new(),
        }
    }

    /// Shows the copy of this account's last home page while the server is asked.
    fn restore(&mut self, cx: &mut Cx) {
        let Some(account) = home_copy::current(&cx.client) else { return };
        let Some((answers, pictures)) = home_copy::read(&cx.home_copy, &account) else { return };
        let card = Reader::Card(&answers);
        let Ok(head) = head(&card) else { return };
        for (url, size, bytes) in pictures {
            cx.images.seed(url, &size, bytes);
        }
        for (keys, part) in self.set(cx, head) {
            if let Ok(rows) = part.rows(&card) {
                self.answered(cx, &keys, Ok(rows));
            }
        }
        // A row the copy lacks does not hide those under it.
        for (part, &key) in self.parts.iter_mut().zip(&self.keys) {
            part.get_or_insert_with(|| empty(key));
        }
        self.lay(cx);
        // An empty copy shows nothing: the server says whether there is nothing.
        self.loaded &= !self.rows.is_empty();
        self.from_card = self.loaded;
    }

    /// The server's answer to `head`, and what is left to ask it.
    fn read(&mut self, cx: &mut Cx, head: Head, answers: Arc<Answers>) {
        self.from_card = false;
        self.whole = head.started.is_some() && head.recent.is_some();
        if !self.whole {
            cx.cmds.push(Cmd::Partial);
        }
        self.answers = answers;
        let asks = self.set(cx, head);
        self.asking = asks.len();
        for (keys, part) in asks {
            let (noted, asked) = (self.answers.clone(), self.answers.clone());
            cx.spawn(
                move |c| part.rows(&Reader::Server(c, &noted)),
                move |page: &mut Self, cx, answer| page.got(cx, &asked, &keys, answer),
            );
        }
        self.keep(cx);
    }

    /// The answer to one call of the read that noted in `asked`.
    fn got(&mut self, cx: &mut Cx, asked: &Arc<Answers>, keys: &[RowKey], answer: Result<Vec<Row>>) {
        // A newer read asks for every row itself.
        if !Arc::ptr_eq(&self.answers, asked) {
            return;
        }
        self.asking -= 1;
        self.whole &= answer.is_ok();
        self.answered(cx, keys, answer);
        self.keep(cx);
    }

    /// Lays the places of the rows, fills those of `head`, and returns what to ask for the others.
    fn set(&mut self, cx: &mut Cx, head: Head) -> Vec<(Vec<RowKey>, Part)> {
        let old = std::mem::take(&mut self.parts);
        let kept = |key| old.iter().flatten().find(|r| r.key == key && !r.items.is_empty()).cloned();
        self.unread = None;
        let first = |key, kind, items: Option<(String, Vec<Item>)>| {
            let new = items.map(|(name, items)| Rc::new(Row::new(key, kind, &name, items)));
            (key, Some(new.or_else(|| kept(key)).unwrap_or_else(|| empty(key))))
        };
        let unnamed = |items: Option<Vec<Item>>| items.map(|items| (String::new(), items));
        // Most accounts have no queue: the rows under it do not wait for it.
        let queue = (Source::Queue, 0);
        let mut parts = vec![
            first((Source::Started, 0), 0, unnamed(head.started)),
            first((Source::Proposed, 0), 6, head.proposed),
            first((Source::Recent, 0), 1, unnamed(head.recent)),
        ];
        // Read again, a new row does not hide those under it while it is awaited.
        let awaited = |key| (key, kept(key).or_else(|| self.loaded.then(|| empty(key))));
        let mut asks = Vec::new();
        // Always offered, to be added; read only once on the page.
        parts.insert(1, (queue, Some(kept(queue).unwrap_or_else(|| empty(queue)))));
        if layout::visible(&self.layout(cx), &layout::zone(queue)) {
            asks.push((vec![queue], Part::Queue));
        }
        if head.libraries.iter().any(|l| has(l, &[Kind::Album])) {
            parts.push(awaited((Source::Played, 0)));
            asks.push((vec![(Source::Played, 0)], Part::Played));
        }
        for library in &head.libraries {
            let id = library.id;
            let sources: [(Source, &[Kind]); 3] = [
                (Source::Videos, &[Kind::Movie, Kind::Series]),
                (Source::Albums, &[Kind::Album]),
                (Source::Spoken, &[Kind::Book, Kind::Podcast]),
            ];
            let keys: Vec<RowKey> = sources.into_iter().filter(|(_, kinds)| has(library, kinds)).map(|(source, _)| (source, id)).collect();
            parts.extend(keys.iter().map(|&key| awaited(key)));
            asks.push((keys, Part::Library(library.clone())));
        }
        (self.keys, self.parts) = parts.into_iter().unzip();
        cx.libraries = head.libraries;
        self.lay(cx);
        asks
    }

    /// The page goes to the card once all of it has answered.
    fn keep(&self, cx: &Cx) {
        // Another account came while the answers did: they are not this one's.
        if self.asking > 0 || !self.whole || cx.client.turn() != self.turn {
            return;
        }
        let Some(account) = home_copy::current(&cx.client) else { return };
        let Some(first) = self.rows.iter().find(|r| !r.items.is_empty()) else { return };
        let top = first.items.first().map(|item| self.media(item));
        let pictures = top.into_iter().flat_map(|m| [m.fanart_url.clone(), m.logo_url.clone()]);
        let pictures: Vec<String> = pictures.chain(first.items.iter().take(SEEN).map(|i| i.media.poster_url.clone())).flatten().collect();
        let (answers, files, dir) = (self.answers.clone(), cx.images.downloaded(), cx.home_copy.clone());
        let (client, turn) = (cx.client.clone(), self.turn);
        std::thread::spawn(move || {
            std::thread::sleep(PICTURES_IN);
            let before = home_copy::read(&dir, &account).map(|(_, pictures)| pictures).unwrap_or_default();
            let mut kept = Vec::new();
            for url in pictures {
                let new = files.of(&url);
                if new.is_empty() {
                    kept.extend(before.iter().filter(|p| p.0 == url).cloned());
                }
                kept.extend(new.into_iter().map(|(size, bytes)| (url.clone(), size.to_string(), bytes)));
            }
            let still = || home_copy::still(&client, turn, &account);
            if let Err(e) = home_copy::write(&dir, &account, &answers, &kept, still) {
                eprintln!("home copy not written: {e}");
            }
        });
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
        let chosen = self.layout(cx);
        let rows = if matches!(self.mode, Mode::Edit(_)) {
            self.arranged(cx)
        } else {
            let places = layout::arrange(self.keys.iter().zip(&self.parts).collect(), &chosen, |p| layout::zone(*p.0));
            // A row is not kept waiting for a hidden one above it.
            let places = places.into_iter().filter(|p| layout::visible(&chosen, &layout::zone(*p.0)));
            let rows = places.map_while(|p| p.1.clone()).filter(|r| !r.items.is_empty()).collect();
            let rows = with_tv(rows, &cx.tv_tiles(Offer::Channels), &cx.tv_tiles(Offer::Apps));
            let mut rows = layout::arrange(rows, &chosen, |r| layout::zone(r.key));
            rows.retain(|r| layout::visible(&chosen, &layout::zone(r.key)));
            rows
        };
        self.focus = refocus(&self.rows, &self.focus, &rows);
        self.rows = rows;
        self.loaded = !self.rows.is_empty() || self.parts.iter().all(Option::is_some);
        if self.on_top {
            self.focus.set(0, 0);
        }
        // Without a film or an album there is no title on top.
        self.on_top = self.rows.is_empty() || (self.on_top && self.rows.iter().any(|r| !r.items.is_empty()));
        if self.rows.is_empty() && self.mode == Mode::Button {
            self.mode = Mode::Browse;
        }
        self.settle(cx);
    }

    fn item(&self, (row, col): (usize, usize)) -> Option<&Item> {
        self.rows.get(row)?.items.get(col)
    }

    fn app(&self) -> Option<&TvApp> {
        self.rows.get(self.focus.row())?.apps.get(self.focus.col()).filter(|_| !self.on_top)
    }

    fn at(&self) -> (usize, usize) {
        if self.on_top { self.top() } else { (self.focus.row(), self.focus.col()) }
    }

    /// The card whose title is on top: the first of the first row that has cards.
    fn top(&self) -> (usize, usize) {
        (self.rows.iter().position(|r| !r.items.is_empty()).unwrap_or(0), 0)
    }

    /// In the rows, not arranging them.
    fn browsing(&self) -> bool {
        self.mode == Mode::Browse
    }

    fn media<'a>(&'a self, item: &'a Item) -> &'a Media {
        self.details.get(&item.media.id).unwrap_or(&item.media)
    }

    /// Focus has rested: asks for what is missing about the card and its neighbours.
    fn settle(&mut self, cx: &mut Cx) {
        self.follow.settle();
        for id in around(self.at()).filter_map(|at| self.item(at)).filter(|i| i.lacks_hero()).map(|i| i.media.id).collect::<Vec<_>>() {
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
        item.resume.is_some() || item.queued.is_some() || item.media.kind == Kind::Movie
    }

    fn play(&self, cx: &mut Cx) {
        if let Some(item) = self.item(self.at()).filter(|i| Self::playable(i)) {
            let episode = item.resume.as_ref().and_then(|r| r.episode).or_else(|| item.queued.as_ref()?.episode);
            cx.cmds.push(Cmd::Play(Target { media: item.media.id, episode }));
        }
    }

    fn open(&self, cx: &mut Cx) {
        if let Some(item) = self.item(self.at()) {
            cx.cmds.push(Cmd::Open(title(self.media(item).clone())));
        }
    }

    /// The focused card of "Continue watching", which can leave that row.
    fn removable(&self) -> Option<Leaving> {
        let item = self.item(self.at()).filter(|_| !self.on_top && self.browsing())?;
        if !item.proposals.is_empty() {
            return Some(Leaving::Proposed(item.proposals.clone()));
        }
        item.resume.as_ref().map(|_| Leaving::Started(item.media.id))
    }

    /// The title on top is the first card.
    fn go_top(&mut self) {
        self.focus.set(0, 0);
        self.on_top = true;
    }

    /// The first button of the title on top: "Play" is not there when nothing plays.
    fn first_button(&self) -> usize {
        usize::from(!self.item(self.top()).is_some_and(Self::playable))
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
            Key::Ok if self.rows.is_empty() && self.hides_something(cx) => self.customize(cx),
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

    fn on_card_copy(&self) -> bool {
        self.from_card
    }

    fn load(&mut self, cx: &mut Cx) {
        if !std::mem::replace(&mut self.restored, true) {
            self.restore(cx);
        }
        let work = |c: &Client| {
            let answers = Arc::new(Answers::default());
            let head = head(&Reader::Server(c, &answers))?;
            Ok((head, answers))
        };
        cx.spawn(livetv::status, |_: &mut Self, cx, answer| match answer {
            Ok(status) => cx.live = status.available.then_some(status),
            // A server without live TV, or an account not allowed to see it.
            Err(Error::Status(403 | 404)) => cx.live = None,
            Err(_) => {}
        });
        let turn = cx.client.turn();
        let done = move |page: &mut Self, cx: &mut Cx, (head, answers)| {
            page.turn = turn;
            page.read(cx, head, answers);
        };
        // The copy is asked for as a page not there yet: tried again until the server answers.
        if self.loaded && !self.from_card { cx.extra(work, done) } else { cx.fetch(work, done) }
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
        let shown = |source| self.rows.iter().find(|r| r.key.0 == source).map_or(&[][..], |r| &r.apps);
        let same = shown(Source::Channels) == cx.tv_tiles(Offer::Channels) && shown(Source::Apps) == cx.tv_tiles(Offer::Apps);
        if self.loaded && !same {
            self.lay(cx);
        }
    }

    fn plays(&self) -> bool {
        self.browsing() && self.item(self.at()).is_some_and(Self::playable)
    }

    fn likely_file(&self, target: Target) -> Option<i64> {
        let item = self.item(self.at()).filter(|i| i.media.id == target.media)?;
        item.resume.as_ref().filter(|r| r.episode == target.episode)?.file
    }

    fn menu(&mut self, cx: &mut Cx) -> bool {
        if !self.browsing() {
            // While arranging: puts a held zone back, or closes the options.
            self.key(Key::Menu, cx);
            return true;
        }
        // On a card of the queue: the panel, on that title.
        let card = self.item(self.at()).filter(|_| !self.on_top);
        if let Some((item, queued)) = card.and_then(|i| Some((i, i.queued.as_ref()?))) {
            cx.cmds.push(Cmd::ShowQueue(Some(Target { media: item.media.id, episode: queued.episode })));
            return true;
        }
        self.leaving = self.removable();
        let asked = self.leaving.as_ref().zip(self.item(self.at()));
        cx.cmds.extend(asked.map(|(leaving, i)| match leaving {
            Leaving::Started(_) => Cmd::AskUnresume { name: i.media.title.clone(), series: i.media.kind == Kind::Series },
            Leaving::Proposed(_) => Cmd::AskDismiss { name: i.media.title.clone() },
        }));
        self.leaving.is_some()
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        match self.mode {
            Mode::Edit(edit::At::Add) => return self.add(index, cx),
            Mode::Edit(edit::At::Reset) => return self.reset(cx),
            _ => {}
        }
        match self.leaving.take() {
            Some(Leaving::Started(id)) => unresume(cx, id, |page: &mut Self, cx| page.load(cx)),
            // Proposed by several people: each proposal goes.
            Some(Leaving::Proposed(ids)) => ids.into_iter().for_each(|id| {
                let path = format!("/api/social/recommendations/{id}/dismiss");
                cx.act("POST", path, serde_json::Value::Null, |page: &mut Self, cx| page.load(cx));
            }),
            None => {}
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match self.mode.clone() {
            Mode::Button => return self.button_key(key, cx),
            Mode::Edit(at) => return self.edit_key(key, at, cx),
            Mode::Browse if self.on_top => return self.top_key(key, cx),
            Mode::Browse => {}
        }
        match key {
            Key::Ok if self.app().is_some() => {
                let offer = if self.rows[self.focus.row()].key.0 == Source::Channels { Offer::Channels } else { Offer::Apps };
                cx.cmds.extend(self.app().map(|a| Cmd::TvApp(offer, a.id.clone())));
            }
            Key::Ok if self.item(self.at()).is_some_and(|i| i.queued.is_some()) => self.play(cx),
            Key::Ok => self.open(cx),
            Key::PlayPause => self.play(cx),
            Key::Back => self.go_top(),
            Key::Up if self.focus.row() == 0 && self.rows.iter().any(|r| !r.items.is_empty()) => self.go_top(),
            // A held arrow only brings the row back to its start.
            Key::Left if self.focus.col() == 0 && cx.running => {}
            Key::Left if self.focus.col() == 0 => self.edit_row(cx),
            _ => {
                if self.focus.press(key) {
                    self.follow.moved(cx, Self::settle);
                } else if key == Key::Down {
                    self.mode = Mode::Button;
                }
            }
        }
    }

    fn at_top(&self) -> bool {
        self.on_top
    }

    fn picture(&self, size: (f32, f32)) -> Option<Spec> {
        let media = &self.item(self.top()).filter(|_| self.at_top())?.media;
        draw::backdrop(media, size).or_else(|| media.cover().filter(|_| media.kind.square()).map(|url| draw::glow(url)))
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<HomeData>();
        data.set_loaded(self.loaded);
        let all_hidden = self.loaded && self.rows.is_empty() && self.hides_something(cx);
        data.set_empty(self.loaded && self.rows.is_empty() && !all_hidden && self.browsing());
        let (admin, hosted) = empty_home(cx.client.user().as_ref(), cx.client.server().as_deref());
        data.set_admin(admin);
        data.set_hosted(hosted);
        data.set_focused(cx.focused);
        let editing = match &self.mode {
            Mode::Edit(at) => Some(at.clone()),
            _ => None,
        };
        data.set_editing(editing.is_some());
        if let Some(at) = &editing {
            self.draw_edit(&data, at, cx);
        }
        // The zone whose controls are in focus; without one while arranging, the focus is under the rows.
        let (zone, hide) = match &editing {
            Some(edit::At::Zone { key, hide }) => (Some(key.as_str()), *hide),
            _ => (None, false),
        };
        let below = self.mode == Mode::Button || (editing.is_some() && zone.is_none());
        let row = match zone {
            Some(zone) => self.anchor(zone).unwrap_or(0),
            None if below => self.rows.len().saturating_sub(1),
            None => self.focus.row(),
        };
        let size = cx.size();
        // What is in "Continue watching" was not seen.
        let hidden = spoiler::hidden(cx.client.user().as_ref(), false);
        let images = &mut cx.images;

        data.set_titled(self.item(self.top()).is_some());
        if let Some(item) = self.item(self.top()) {
            let media = self.media(item);
            let mut meta = draw::meta(images, media, hidden.overview, media.watched);
            if let Some(words) = &item.words {
                meta.overview = words.into();
            }
            data.set_meta(meta);
            data.set_playable(Self::playable(item));
            data.set_resume_seconds(item.resume.as_ref().map_or(0, |r| r.seconds as i32));
        }
        data.set_button(if self.on_top && cx.focused && self.browsing() { self.button.max(self.first_button()) as i32 } else { -1 });

        let browsing = self.browsing();
        let mut shelves = std::mem::take(&mut self.shelves);
        shelves.retain(|key, _| self.rows.iter().any(|r| r.key == *key));
        let mut tops = Vec::with_capacity(self.rows.len());
        let mut y = 0.0;
        for line in &self.rows {
            tops.push(y);
            y += if line.len() == 0 { EMPTY } else { HEAD + POSTERS + SPACE };
            if browsing && !self.on_top && tops.len() == row + 1 && !line.squares() {
                y += CAPTION;
            }
        }
        // Empty zones are short: more of them fit than rows of posters.
        let near = |r: usize| match editing {
            Some(_) => (-900.0..1300.0).contains(&(tops[r] - tops.get(row).copied().unwrap_or(0.0))),
            None => near(row, r),
        };
        for (r, line) in self.rows.iter().enumerate() {
            let (shelf, covers) = shelves.entry(line.key).or_default();
            let here = !self.on_top && r == row && browsing;
            let near = near(r);
            let col = self.focus.col_of(r);
            if line.squares() {
                let things = line.items.iter().map(|item| Thing::from(&item.media)).chain(line.apps.iter().map(Thing::from));
                let things = things.map(|thing| Thing { picture: thing.picture.filter(|_| near), ..thing }).collect::<Vec<_>>();
                covers.draw(images, CoverKind::Cover, things.into_iter(), col, here && cx.focused, size.0);
                continue;
            }
            sync(&covers.covers, Vec::new());
            let items = line.items.iter().map(|item| {
                let started = item.resume.as_ref().map(|r| (resume_label(&r.label, hidden.title), r.minutes, r.progress));
                let queued = item.queued.as_ref().map(|q| (resume_label(&q.label, hidden.title), 0, q.progress));
                Shown { media: self.media(item), resume: started.or(queued) }
            });
            let follow = (here && cx.focused).then_some(&self.follow);
            shelf.hides = hidden.overview;
            shelf.draw(images, items, col, follow, near, size);
            if let Some(words) = line.items.get(col).and_then(|item| item.words.as_ref()) {
                shelf.caption.meta.overview = words.into();
            }
        }
        data.set_high(cx.high());
        // Under the last row; in its place when every zone is hidden.
        let customize_y = if self.rows.is_empty() { 500.0 } else { LOW + y - 20.0 };
        data.set_customize_y(customize_y);
        data.set_customize(cx.focused && (self.mode == Mode::Button || all_hidden));
        data.set_scroll(if below {
            (customize_y - 850.0).max(0.0)
        } else if self.on_top {
            0.0
        } else {
            LOW + tops.get(row).copied().unwrap_or(0.0) - cx.high()
        });
        let zones: Vec<String> = self.rows.iter().map(|r| layout::zone(r.key)).collect();
        // One pair of controls per zone, on the focused row or the zone's first.
        let handle = |r: usize| match zone {
            Some(zone) if zones[r] == zone => match (r == row, cx.focused) {
                (false, _) => -1,
                (true, false) => 0,
                (true, true) => 1 + i32::from(hide),
            },
            _ if r > 0 && zones[r - 1] == zones[r] => -1,
            _ => 0,
        };
        let home_row = |r: usize| {
            let line = &self.rows[r];
            let (shelf, covers) = &shelves[&line.key];
            HomeRow {
                kind: line.kind,
                name: line.name.as_str().into(),
                cards: ModelRc::from(shelf.cards.clone()),
                covers: covers.covers.clone().into(),
                scroll: if line.squares() { covers.scroll } else { shelf.scroll },
                y: LOW + tops[r],
                shown: near(r),
                dim: match zone {
                    Some(zone) => zones[r] != zone,
                    None => below || (!self.on_top && r != row),
                },
                handle: handle(r),
                held: zone == Some(zones[r].as_str()) && self.held.is_some(),
                empty: line.len() == 0,
                caption: shelf.caption.clone(),
            }
        };
        for at in (0..self.slots.len()).rev() {
            if !self.rows.iter().any(|r| r.key == self.slots[at]) {
                self.slots.remove(at);
                if at < self.model.row_count() {
                    self.model.remove(at);
                }
            }
        }
        let new: Vec<RowKey> = self.rows.iter().map(|r| r.key).filter(|key| !self.slots.contains(key)).collect();
        self.slots.extend(new);
        let rows = self.slots.iter().filter_map(|&key| self.rows.iter().position(|r| r.key == key)).map(home_row);
        sync(&self.model, rows.collect());
        self.shelves = shelves;
        data.set_rows(self.model.clone().into());
    }
}

/// Whether row `r` has its cards while `row` has the focus.
fn near(row: usize, r: usize) -> bool {
    r <= row + 2 && r + 1 >= row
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
        let id = old[was].items.get(col).map(Item::id);
        let col = row.items.iter().position(|i| Some(i.id()) == id).unwrap_or(col);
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

/// The TV's channels go second and its apps third: the title on top is that of the first row.
fn with_tv(mut rows: Vec<Rc<Row>>, channels: &[TvApp], apps: &[TvApp]) -> Vec<Rc<Row>> {
    for (source, kind, tiles) in [(Source::Apps, 5, apps), (Source::Channels, 8, channels)] {
        if !rows.is_empty() && !tiles.is_empty() {
            let first = rows.iter().position(|r| r.len() > 0).unwrap_or(0);
            rows.insert(first + 1, Rc::new(Row { apps: tiles.to_vec(), ..Row::new((source, 0), kind, "", Vec::new()) }));
        }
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
    list.into_iter().filter(|m| m.kind.supported()).map(Item::new).collect()
}

fn recent(from: &Reader, kinds: &str, of: &str) -> Result<Vec<Item>> {
    Ok(plain(from.get::<List<Media>>(kinds, &format!("{RECENT}{of}"))?.0))
}

/// The account's queue; no row without one.
fn queue_row(from: &Reader) -> Result<Vec<Row>> {
    let lists = from.get::<List<Playlist>>(VIDEOS, watch_queue::LISTS)?.0;
    let items = match watch_queue::find(lists) {
        Some(list) => in_queue(from.get::<List<ListRow>>(VIDEOS, &watch_queue::items(list.id))?.0),
        None => Vec::new(),
    };
    Ok(vec![Row::new((Source::Queue, 0), 7, "", items)])
}

fn in_queue(rows: Vec<ListRow>) -> Vec<Item> {
    let item = |row: ListRow| {
        let queued = Queued::of(&row)?;
        let label = queued.episode.map_or_else(String::new, |(season, number, title)| {
            let title = title.map(|t| format!(" - {t}")).unwrap_or_default();
            format!("S{season:02}E{number:02}{title}")
        });
        let ListRow { mut media, watched, progress_percent, .. } = row;
        (media.watched, media.progress_percent) = (watched, progress_percent);
        let progress = if progress_percent < 100.0 { progress_percent / 100.0 } else { 0.0 };
        let queued = InQueue { episode: queued.target.episode, label, progress };
        Some(Item { queued: Some(queued), ..Item::new(media) })
    };
    // A shelf draws every card up to the focused one: the queue's panel has the whole list.
    rows.into_iter().filter_map(item).take(20).collect()
}

fn played(from: &Reader) -> Result<Vec<Row>> {
    let items = plain(from.get::<List<Media>>("", "/api/playback/recently-played?limit=20")?.0);
    Ok(vec![Row::new((Source::Played, 0), 3, "", items)])
}

/// Each kind asked apart: twenty new albums would leave no room for the films.
fn library_rows(from: &Reader, library: &Library) -> Result<Vec<Row>> {
    let of = format!("&libraryId={}", library.id);
    let row = |source, kind, items| Row::new((source, library.id), kind, &library.name, items);
    let videos = if has(library, &[Kind::Movie, Kind::Series]) { recent(from, VIDEOS, &of)? } else { Vec::new() };
    let albums = if has(library, &[Kind::Album]) { recent(from, MUSIC, &of)? } else { Vec::new() };
    let mut books = if has(library, &[Kind::Book, Kind::Podcast]) { recent(from, spoken::KINDS, &of)? } else { Vec::new() };
    books.retain(|item| item.media.heard());
    let kind = if videos.is_empty() { 2 } else { 4 };
    Ok(vec![row(Source::Videos, 2, videos), row(Source::Albums, kind, albums), row(Source::Spoken, 2, books)])
}

fn resume_label(label: &str, hide_title: bool) -> &str {
    if hide_title { spoiler::number_only(label) } else { label }
}

/// An entry of "Continue watching"; a newer server says of the title what the page's top shows.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(flatten)]
    item: ContinueItem,
    overview: Option<String>,
    logo_url: Option<String>,
    rating: Option<f32>,
    /// Sent, even empty, by a server that also sends the year and the length.
    genres: Option<Vec<String>>,
    year: Option<i32>,
    runtime: Option<i32>,
}

fn started(list: Vec<Entry>) -> Vec<Item> {
    let started = list.into_iter().filter(|e| e.item.media_type.supported()).map(|e| {
        let (i, told) = (e.item, e.genres.is_some());
        let media = Media {
            id: i.media_id,
            title: i.media_title,
            kind: i.media_type,
            poster_url: i.poster_url,
            fanart_url: i.fanart_url,
            overview: e.overview,
            logo_url: e.logo_url,
            rating: e.rating,
            genres: e.genres.unwrap_or_default(),
            year: e.year,
            runtime: e.runtime,
            ..Media::default()
        };
        let resume = Resumed {
            episode: i.episode_id,
            file: i.media_file_id,
            label: i.episode_label.unwrap_or_default(),
            minutes: draw::minutes(i.duration_seconds - i.position_seconds),
            progress: if i.duration_seconds > 0.0 { (i.position_seconds / i.duration_seconds) as f32 } else { 0.0 },
            seconds: i.position_seconds,
            told,
        };
        Item { resume: Some(resume), ..Item::new(media) }
    });
    started.collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recommendation {
    #[serde(default)]
    id: i64,
    media_id: i64,
    #[serde(default)]
    media_type: Kind,
    title: String,
    poster_url: Option<String>,
    fanart_url: Option<String>,
    message: Option<String>,
    sender: Sender,
}

#[derive(Deserialize)]
struct Sender {
    username: String,
}

/// What others proposed to this account, the last first, each title once; and who did.
fn proposed(list: Vec<Recommendation>) -> (String, Vec<Item>) {
    let (mut names, mut items) = (Vec::<String>::new(), Vec::<Item>::new());
    for one in list.into_iter().filter(|r| r.media_type.supported()) {
        if let Some(item) = items.iter_mut().find(|i| i.media.id == one.media_id) {
            item.proposals.push(one.id);
            continue;
        }
        let name = one.sender.username;
        let words = match one.message.filter(|m| !m.trim().is_empty()) {
            Some(message) => format!("{name} · {}", message.trim()),
            None => name.clone(),
        };
        if !names.contains(&name) {
            names.push(name);
        }
        let media = Media {
            id: one.media_id,
            title: one.title,
            kind: one.media_type,
            poster_url: one.poster_url,
            fanart_url: one.fanart_url,
            ..Media::default()
        };
        items.push(Item { words: Some(words), proposals: vec![one.id], ..Item::new(media) });
    }
    (names.join(", "), items)
}

/// One of the two rows may be missing, not both: the page would open on nothing.
fn first_rows<A, B>(started: Result<A>, recent: Result<B>) -> Result<(Option<A>, Option<B>)> {
    match (started, recent) {
        (Err(e), Err(_)) => Err(e),
        (started, recent) => Ok((started.ok(), recent.ok())),
    }
}

/// The first calls, together: only the list of libraries is needed.
fn head(from: &Reader) -> Result<Head> {
    std::thread::scope(|s| {
        // Each time: the name in the top bar, and a choice about spoilers made elsewhere.
        if let Reader::Server(c, _) = from {
            s.spawn(|| c.identify());
        }
        let resumed = s.spawn(|| from.get::<List<Entry>>("", "/api/playback/continue-watching"));
        // A server without it, or one that refuses it: no row and no word.
        let others = s.spawn(|| from.get::<List<Recommendation>>("", "/api/social/recommendations/received"));
        let added = s.spawn(|| recent(from, VIDEOS, ""));
        let mut libraries = from.get::<List<Library>>("", "/api/libraries/mine")?.0;
        libraries.retain(|l| l.media_types.iter().any(|k| k.supported()));
        let (resumed, added) = first_rows(resumed.join().expect("row"), added.join().expect("row"))?;
        let proposed = others.join().expect("row").ok().map(|l| proposed(l.0));
        Ok(Head { started: resumed.map(|l| started(l.0)), proposed, recent: added, libraries })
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
    fn a_queued_episode_plays_from_its_card_and_says_which_it_is() {
        let row = serde_json::json!({"itemId": 40, "progressPercent": 50, "media": {"id": 7, "title": "Show", "type": "series"},
            "episode": {"id": 71, "episodeNumber": 3, "title": "T", "season": {"seasonNumber": 2}}});
        let items = in_queue(vec![serde_json::from_value(row).unwrap()]);
        let queued = items[0].queued.as_ref().unwrap();
        assert_eq!((queued.label.as_str(), queued.episode, queued.progress), ("S02E03 - T", Some(71), 0.5));
        assert!(HomePage::playable(&items[0]));
        assert_eq!(resume_label(&queued.label, true), "S02E03");
    }

    #[test]
    fn the_queue_is_read_only_once_its_zone_is_on_the_page() {
        let mut cx = Cx::test();
        let head = || Head { started: None, proposed: None, recent: None, libraries: Vec::new() };
        let mut page = HomePage::new();
        assert!(page.set(&mut cx, head()).is_empty(), "hidden unless chosen");
        let account = crate::prefs::account(&cx.client);
        cx.prefs.settings.home_layouts.insert(account, vec![ZoneEntry { key: "queue".into(), visible: true }]);
        assert!(matches!(page.set(&mut cx, head())[..], [(_, Part::Queue)]));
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
    fn a_late_answer_of_an_older_read_changes_nothing() {
        let mut cx = Cx::test();
        let mut page = HomePage::new();
        let older = std::mem::take(&mut page.answers);
        let key = (Source::Recent, 0);
        (page.keys, page.parts) = (vec![key], vec![Some(row(plain(vec![Media { id: 2, kind: Kind::Movie, ..Media::default() }])))]);
        let late = Row::new(key, 1, "", plain(vec![Media { id: 1, kind: Kind::Movie, ..Media::default() }]));
        page.got(&mut cx, &older, &[key], Ok(vec![late]));
        assert_eq!(page.parts[0].as_ref().map(|r| r.items[0].media.id), Some(2));
    }

    #[test]
    fn only_a_started_card_in_the_rows_can_be_removed() {
        let resumed = Item {
            resume: Some(Resumed { episode: None, file: None, label: String::new(), minutes: 1, progress: 0.5, seconds: 1.0, told: false }),
            ..Item::new(Media { id: 4, kind: Kind::Movie, ..Media::default() })
        };
        let mut page = HomePage::new();
        page.rows = vec![row(vec![resumed]), row(plain(vec![Media { id: 5, kind: Kind::Movie, ..Media::default() }]))];
        page.focus = Focus::new(&[1, 1], Vertical::Remember);
        assert_eq!(page.removable(), None, "the title on top keeps Menu for the bar");
        page.on_top = false;
        assert_eq!(page.removable(), Some(Leaving::Started(4)));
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
        assert!(with_tv(Vec::new(), &[app("1")], &[app("a")]).is_empty(), "the title on top needs a film");
        assert_eq!(with_tv(vec![films(1)], &[], &[]).len(), 1);
        let mut page = HomePage::new();
        page.rows = with_tv(vec![films(1), films(2)], &[], &[app("a"), app("b")]);
        page.focus = refocus(&[], &page.focus, &page.rows);
        assert_eq!(page.app(), None);
        page.on_top = false;
        page.focus.set(1, 1);
        assert_eq!(page.app(), Some(&app("b")));
        assert!(!page.plays() && page.removable().is_none());
        // One less: the focus stays in the row.
        let next = refocus(&page.rows, &page.focus, &with_tv(vec![films(1), films(2)], &[], &[app("a")]));
        assert_eq!((next.row(), next.col()), (1, 0));
        let sources: Vec<_> = with_tv(vec![films(1)], &[app("1")], &[app("a")]).iter().map(|r| r.key.0).skip(1).collect();
        assert_eq!(sources, [Source::Channels, Source::Apps], "each in its own row");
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
    fn the_copy_shows_at_once_and_proves_nothing_until_the_server_answers() {
        let dir = std::env::temp_dir().join(format!("fliks-tv-{}-card", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let session = serde_json::json!({"server": server(), "user": {"id": 1, "username": "a", "avatar": null},
            "tokens": {"accessToken": "a", "refreshToken": "r"}});
        std::fs::write(dir.join("session.json"), session.to_string()).unwrap();
        let mut cx = Cx::test();
        cx.client = Arc::new(Client::open(dir.join("session.json")).unwrap());
        cx.home_copy = dir.join("home");
        let answers = Arc::new(Answers::default());
        let from = Reader::Server(&cx.client, &answers);
        let read = head(&from).unwrap();
        library_rows(&from, &read.libraries[0]).unwrap();
        let account = home_copy::current(&cx.client).unwrap();
        home_copy::write(&cx.home_copy, &account, &answers, &[], || true).unwrap();

        let chosen = ["recently-added", "library-recent:3"].map(|key| ZoneEntry { key: key.into(), visible: true });
        layout::save(&mut cx, chosen.into());
        let mut page = HomePage::new();
        page.load(&mut cx);
        assert!(page.ready() && page.on_card_copy());
        assert_eq!(page.rows.iter().map(|r| r.len()).collect::<Vec<_>>(), [1, 1, 20]);
        assert!(!crate::app::proves(Some(&page), false), "the server has not answered");
        assert!(crate::app::proves(Some(&page), true), "it had its time, as without a copy");
        page.read(&mut cx, read, answers);
        assert!(!page.on_card_copy() && crate::app::proves(Some(&page), false));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_top_of_the_page_asks_no_more_of_a_server_that_says_it_all() {
        let entry = |more: serde_json::Value| {
            let mut entry = serde_json::json!({"mediaId": 1, "mediaTitle": "Film", "mediaType": "movie",
                "positionSeconds": 60.0, "durationSeconds": 5400.0});
            entry.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            started(vec![serde_json::from_value(entry).unwrap()]).remove(0)
        };
        assert!(entry(serde_json::json!({})).lacks_hero(), "an older server");
        let some = serde_json::json!({"overview": "Words", "logoUrl": null, "rating": 7.4});
        assert!(entry(some).lacks_hero(), "a server without the genres");
        let item = entry(serde_json::json!({"genres": [], "year": 2001, "runtime": 90, "rating": 7.4}));
        assert!(!item.lacks_hero(), "no genre is still an answer");
        assert_eq!((item.media.year, item.media.runtime, item.media.rating), (Some(2001), Some(90), Some(7.4)));
    }

    #[test]
    fn menu_takes_a_proposed_title_off_with_every_proposal_of_it() {
        let one = |id: i64, media: i64| serde_json::json!({"id": id, "mediaId": media, "mediaType": "movie", "title": "Film", "sender": {"username": "Ann"}});
        let (_, items) = proposed([one(7, 1), one(8, 1)].into_iter().map(|v| serde_json::from_value(v).unwrap()).collect());
        let mut page = HomePage::new();
        page.rows = vec![row(items)];
        page.focus = Focus::new(&[1], Vertical::Remember);
        page.on_top = false;
        assert_eq!(page.removable(), Some(Leaving::Proposed(vec![7, 8])));
        page.rows = vec![row(plain(vec![Media::default()]))];
        assert_eq!(page.removable(), None);
    }

    #[test]
    fn a_proposed_title_comes_once_with_who_and_what_they_wrote() {
        let one = |id: i64, name: &str, message: Option<&str>| serde_json::json!({"mediaId": id, "mediaType": "movie", "title": "Film", "message": message, "sender": {"username": name}});
        let list = [one(1, "Ann", Some("For you")), one(2, "Bo", None), one(1, "Bo", Some("Again"))];
        let (names, items) = proposed(list.into_iter().map(|v| serde_json::from_value(v).unwrap()).collect());
        assert_eq!(names, "Ann, Bo");
        let shown: Vec<_> = items.iter().map(|i| (i.media.id, i.words.as_deref().unwrap())).collect();
        assert_eq!(shown, [(1, "Ann · For you"), (2, "Bo")]);
    }

    #[test]
    fn new_albums_do_not_hide_the_films() {
        let dir = std::env::temp_dir().join(format!("fliks-tv-{}-home", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let session = serde_json::json!({"server": server(), "tokens": {"accessToken": "a", "refreshToken": "r"}});
        std::fs::write(dir.join("session.json"), session.to_string()).unwrap();
        let client = Client::open(dir.join("session.json")).unwrap();
        let answers = Answers::default();
        let from = Reader::Server(&client, &answers);
        let head = head(&from).unwrap();
        let rows = library_rows(&from, &head.libraries[0]).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(head.recent.unwrap()[0].media.id, 1);
        let rows: Vec<_> = rows.iter().filter(|r| !r.items.is_empty()).map(|r| (r.kind, r.items.len(), r.items[0].media.id)).collect();
        assert_eq!(rows, [(2, 1, 1), (4, 20, 2)]);
    }
}
