use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use fliks_core::api::{Client, Error, Result};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{ContinueItem, Kind, Library, List, Media};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::player::Target;
use super::{Cmd, Cx, Page, Section, title};
use crate::covers::{CoverShelf, Thing};
use crate::draw::{self, sync};
use crate::images::Spec;
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, CoverKind, HomeData, HomeRow, Screen};

/// Where the rows start, under the title on top and once it has left.
const LOW: f32 = 670.0;
const HIGH: f32 = 56.0;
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
    label: String,
    minutes: i32,
    progress: f32,
    seconds: f64,
}

struct Row {
    /// 0: continue watching, 1: recently added, 2: a library, 3: recently listened, 4: the albums of a library that has more.
    kind: i32,
    name: String,
    items: Vec<Item>,
}

impl Row {
    /// A row holds albums, or films and shows, never both.
    fn albums(&self) -> bool {
        self.items.first().is_some_and(|i| i.media.kind == Kind::Album)
    }
}

struct Loaded {
    rows: Vec<Row>,
    libraries: Vec<Library>,
}

pub struct HomePage {
    rows: Vec<Row>,
    focus: Focus,
    /// Focus is on the title on top, on this button.
    on_top: bool,
    button: usize,
    loaded: bool,
    follow: Follow,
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
            rows: Vec::new(),
            focus: Focus::new(&[], Vertical::Remember),
            on_top: true,
            button: 0,
            loaded: false,
            follow: Follow::default(),
            details: HashMap::new(),
            asked: HashSet::new(),
            model: Rc::default(),
            shelves: Vec::new(),
            covers: Vec::new(),
        }
    }

    fn set(&mut self, cx: &mut Cx, data: Loaded) {
        cx.libraries = data.libraries;
        self.focus.resize(&data.rows.iter().map(|r| r.items.len()).collect::<Vec<_>>());
        self.rows = data.rows;
        self.loaded = true;
        self.on_top |= self.rows.is_empty();
        self.settle(cx);
    }

    fn item(&self, (row, col): (usize, usize)) -> Option<&Item> {
        self.rows.get(row)?.items.get(col)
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
        cx.fetch(load, |page: &mut Self, cx, data| page.set(cx, data));
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
    }

    fn plays(&self) -> bool {
        self.item(self.at()).is_some_and(Self::playable)
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        if self.on_top {
            return self.top_key(key, cx);
        }
        match key {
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
        let row = self.focus.row();
        let size = cx.size();
        let images = &mut cx.images;

        if let Some(item) = self.item((0, 0)) {
            data.set_meta(draw::meta(images, self.media(item)));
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
            y += HEAD + POSTERS + SPACE + if here && !line.albums() { CAPTION } else { 0.0 };
            let near = r <= row + 2 && r + 1 >= row;
            if line.albums() {
                let things = line.items.iter().map(|item| {
                    let thing = Thing::from(&item.media);
                    Thing { picture: thing.picture.filter(|_| near), ..thing }
                });
                self.covers[r].draw(images, CoverKind::Cover, things, self.focus.col_of(r), here && cx.focused, size.0);
                continue;
            }
            sync(&self.covers[r].covers, Vec::new());
            let items = line.items.iter().map(|item| Shown {
                media: self.media(item),
                resume: item.resume.as_ref().map(|r| (r.label.as_str(), r.minutes, r.progress)),
            });
            let follow = (here && cx.focused).then_some(&self.follow);
            shelf.draw(images, items, self.focus.col_of(r), follow, near, size);
        }
        let from = if self.on_top { LOW } else { HIGH - tops.get(row).copied().unwrap_or(0.0) };
        let rows = self.rows.iter().zip(shelves.iter().zip(&self.covers)).enumerate().map(|(r, (line, (shelf, covers)))| HomeRow {
            kind: line.kind,
            name: line.name.as_str().into(),
            cards: ModelRc::from(shelf.cards.clone()),
            covers: covers.covers.clone().into(),
            scroll: if line.albums() { covers.scroll } else { shelf.scroll },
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

/// The cards on each side of one, then itself.
fn around((row, col): (usize, usize)) -> impl Iterator<Item = (usize, usize)> {
    col.checked_sub(1).into_iter().chain([col + 1, col]).map(move |col| (row, col))
}

fn load(c: &Client) -> Result<Loaded> {
    const RECENT: &str = "/api/media/recently-added?mode=file&limit=20&excludeWatched=true";
    // Once per sign-in: the top bar shows the name.
    if c.user().is_none()
        && let Err(e @ Error::SignedOut) = c.identify()
    {
        return Err(e);
    }
    let row = |kind, name: &str, items| Row { kind, name: name.into(), items };
    let plain =
        |list: Vec<Media>| list.into_iter().filter(|m| m.kind.supported()).map(|media| Item { media, resume: None }).collect::<Vec<_>>();
    // The albums, and the films and shows.
    let split = |list| plain(list).into_iter().partition::<Vec<_>, _>(|i| i.media.kind == Kind::Album);
    let started = c.get::<List<ContinueItem>>("/api/playback/continue-watching")?.0;
    let started = started.into_iter().filter(|i| i.media_type.supported()).map(|i| {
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
            label: i.episode_label.unwrap_or_default(),
            minutes: draw::minutes(i.duration_seconds - i.position_seconds),
            progress: if i.duration_seconds > 0.0 { (i.position_seconds / i.duration_seconds) as f32 } else { 0.0 },
            seconds: i.position_seconds,
        };
        Item { media, resume: Some(resume) }
    });
    let mut rows = vec![row(0, "", started.collect()), row(1, "", split(c.get::<List<Media>>(RECENT)?.0).1)];
    let mut libraries = c.get::<List<Library>>("/api/libraries/mine")?.0;
    libraries.retain(|l| l.media_types.iter().any(|k| k.supported()));
    if libraries.iter().any(|l| l.media_types.contains(&Kind::Album)) {
        rows.push(row(3, "", plain(c.get::<List<Media>>("/api/playback/recently-played?limit=20")?.0)));
    }
    for library in &libraries {
        let items = c.get::<List<Media>>(&format!("{RECENT}&libraryId={}", library.id))?.0;
        let (albums, videos) = split(items);
        let kind = if videos.is_empty() { 2 } else { 4 };
        rows.push(row(2, &library.name, videos));
        rows.push(row(kind, &library.name, albums));
    }
    rows.retain(|r| !r.items.is_empty());
    Ok(Loaded { rows, libraries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_show_not_started_has_no_play_button() {
        let mut page = HomePage::new();
        let media = Media { kind: Kind::Series, ..Media::default() };
        page.rows = vec![Row { kind: 1, name: String::new(), items: vec![Item { media, resume: None }] }];
        assert_eq!(page.first_button(), 1);
        page.rows[0].items[0].media.kind = Kind::Movie;
        assert_eq!(page.first_button(), 0);
    }
}
