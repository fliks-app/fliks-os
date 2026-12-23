use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::{Client, Result};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{ContinueItem, Library, List, Media};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};

use super::player::Target;
use super::{Cmd, Cx, Page, Section, title};
use crate::draw::{self, near, scroll, sync};
use crate::images::{Shade, Spec};
use crate::{AppWindow, Card, HomeData, HomeRow, Screen};

/// How long focus rests before the information and the picture follow it.
const SETTLE: Duration = Duration::from_millis(150);
/// Heights of a row, from its heading to the space before the next one.
const RESUME_ROW: f32 = 424.0;
const POSTER_ROW: f32 = 462.0;

struct Item {
    media: Media,
    /// The episode a "continue watching" card resumes.
    episode: Option<i64>,
    /// Continue watching only: episode label, minutes left, progress, still.
    resume: Option<(String, i32, f32, Option<String>)>,
}

struct Row {
    /// 0: continue watching, 1: recently added, 2: a library.
    kind: i32,
    name: String,
    items: Vec<Item>,
    first: usize,
}

pub struct HomePage {
    rows: Vec<Row>,
    focus: Focus,
    loaded: bool,
    /// The card the information and the picture are about.
    settled: Option<(usize, usize)>,
    settle: Timer,
    /// Full records of "continue watching" titles, and those being asked for.
    details: HashMap<i64, Media>,
    asked: HashSet<i64>,
    /// The title of the front information layer, and which layer that is.
    info: (i64, bool),
    /// The picture that goes with it.
    picture: Option<Spec>,
    model: Rc<VecModel<HomeRow>>,
    cards: Vec<Rc<VecModel<Card>>>,
}

impl HomePage {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            focus: Focus::new(&[], Vertical::Remember),
            loaded: false,
            settled: None,
            settle: Timer::default(),
            details: HashMap::new(),
            asked: HashSet::new(),
            info: (0, false),
            picture: None,
            model: Rc::default(),
            cards: Vec::new(),
        }
    }

    fn set_rows(&mut self, cx: &mut Cx, mut rows: Vec<Row>) {
        // A reload keeps each row where it was.
        for row in &mut rows {
            if let Some(old) = self.rows.iter().find(|r| r.kind == row.kind && r.name == row.name) {
                row.first = old.first.min(row.items.len().saturating_sub(1));
            }
        }
        self.focus.resize(&rows.iter().map(|r| r.items.len()).collect::<Vec<_>>());
        self.rows = rows;
        self.loaded = true;
        self.settle(cx);
    }

    fn item(&self, at: (usize, usize)) -> Option<&Item> {
        self.rows.get(at.0).and_then(|r| r.items.get(at.1))
    }

    /// Focus has rested: show what it is on, and ask for what is missing about it and its neighbours.
    fn settle(&mut self, cx: &mut Cx) {
        let at = (self.focus.row(), self.focus.col());
        self.settled = Some(at);
        for id in around(at).filter_map(|at| self.item(at)).filter(|i| i.resume.is_some()).map(|i| i.media.id).collect::<Vec<_>>() {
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

    /// OK on a card.
    fn activate(&mut self, cx: &mut Cx) {
        let Some(item) = self.item((self.focus.row(), self.focus.col())) else { return };
        if item.resume.is_some() {
            return cx.cmds.push(Cmd::Play(Target { media: item.media.id, episode: item.episode }));
        }
        let media = self.details.get(&item.media.id).unwrap_or(&item.media).clone();
        cx.cmds.push(Cmd::Open(title(media)));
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
        cx.fetch(load_rows, |page: &mut Self, cx, rows| page.set_rows(cx, rows));
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Ok => self.activate(cx),
            Key::PlayPause if self.item((self.focus.row(), self.focus.col())).is_some_and(|i| i.resume.is_some()) => self.activate(cx),
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {
                if !self.focus.press(key) {
                    if key == Key::Left {
                        cx.cmds.push(Cmd::OpenRail);
                    }
                    return;
                }
                let (row, col) = (self.focus.row(), self.focus.col());
                if let Some(shelf) = self.rows.get_mut(row) {
                    let visible = across(cx, shelf.kind);
                    shelf.first = scroll(shelf.first, col, visible);
                }
                cx.after(&self.settle, TimerMode::SingleShot, SETTLE, Self::settle);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) -> Option<Spec> {
        let data = window.global::<HomeData>();
        data.set_loaded(self.loaded);
        let (row, col) = (self.focus.row(), self.focus.col());
        let size = cx.size();
        let fitting = [across(cx, 0), across(cx, 1)];
        let images = &mut cx.images;

        // The neighbours are made ready too; the settled card comes last, so it is served first.
        for at in self.settled.into_iter().flat_map(around) {
            let Some(item) = self.rows.get(at.0).and_then(|r| r.items.get(at.1)) else { continue };
            let media = self.details.get(&item.media.id).unwrap_or(&item.media);
            let meta = draw::meta(images, media);
            let picture = draw::backdrop(&item.media, Shade::Home, size);
            let pictured = picture.as_ref().is_none_or(|spec| images.settled(spec));
            let complete = pictured && (meta.has_logo || meta.show_title) && !self.asked.contains(&media.id);
            // Text, logo and picture change together, once all are there.
            if Some(at) != self.settled || !complete {
                continue;
            }
            // Another title goes on the hidden layer, which then cross-fades to the front.
            if media.id != self.info.0 {
                self.info = (media.id, !self.info.1);
            }
            if self.info.1 {
                data.set_info_b(meta);
            } else {
                data.set_info_a(meta);
            }
            data.set_info_b_front(self.info.1);
            self.picture = picture;
        }

        let mut y = 0.0;
        let mut rows = Vec::new();
        self.cards.resize_with(self.rows.len(), Default::default);
        for (r, (shelf, cards)) in self.rows.iter().zip(&self.cards).enumerate() {
            let visible = r + 1 >= row && r <= row + 1;
            let first = shelf.first;
            let whole = fitting[usize::from(shelf.kind != 0)];
            let drawn = shelf.items.iter().enumerate().map(|(c, item)| {
                let focused = r == row && c == col && cx.focused;
                let near = visible && near(c, first, whole);
                let Some((label, left, progress, still)) = &item.resume else {
                    return draw::poster(images, &item.media, c, near, 220, focused);
                };
                let url = still.as_deref().or(item.media.fanart_url.as_deref()).filter(|_| near);
                let (image, loaded) = draw::card(images, url, 380, 214, 16);
                Card {
                    title: item.media.title.as_str().into(),
                    label: label.as_str().into(),
                    minutes: *left,
                    progress: *progress,
                    image,
                    loaded,
                    col: c as i32,
                    shown: true,
                    focused,
                    ..Card::default()
                }
            });
            sync(cards, drawn.collect());
            rows.push(HomeRow {
                kind: shelf.kind,
                name: shelf.name.as_str().into(),
                cards: ModelRc::from(cards.clone()),
                first: first as i32,
                y,
                shown: r >= row,
            });
            y += if shelf.kind == 0 { RESUME_ROW } else { POSTER_ROW };
        }
        sync(&self.model, rows);
        data.set_rows(self.model.clone().into());
        data.set_row(row as i32);
        self.picture.clone()
    }
}

/// How many cards of a row show whole.
fn across(cx: &Cx, kind: i32) -> usize {
    if kind == 0 { cx.across(284.0, 380.0, 36.0) } else { cx.across(284.0, 220.0, 30.0) }
}

/// The cards on each side of one, then itself.
fn around((row, col): (usize, usize)) -> impl Iterator<Item = (usize, usize)> {
    col.checked_sub(1).into_iter().chain([col + 1, col]).map(move |col| (row, col))
}

fn load_rows(c: &Client) -> Result<Vec<Row>> {
    const RECENT: &str = "/api/media/recently-added?mode=file&limit=20&excludeWatched=true";
    let row = |kind, name: &str, items| Row { kind, name: name.into(), items, first: 0 };
    let plain = |list: Vec<Media>| {
        list.into_iter().filter(|m| m.kind.supported()).map(|media| Item { media, episode: None, resume: None }).collect::<Vec<_>>()
    };
    let started = c.get::<List<ContinueItem>>("/api/playback/continue-watching")?.0;
    let started = started.into_iter().filter(|i| i.media_type.supported()).map(|i| {
        let media = Media { id: i.media_id, title: i.media_title, kind: i.media_type, fanart_url: i.fanart_url, ..Media::default() };
        let left = draw::minutes(i.duration_seconds - i.position_seconds);
        let progress = if i.duration_seconds > 0.0 { (i.position_seconds / i.duration_seconds) as f32 } else { 0.0 };
        Item { media, episode: i.episode_id, resume: Some((i.episode_label.unwrap_or_default(), left, progress, i.still_url)) }
    });
    let mut rows = vec![row(0, "", started.collect()), row(1, "", plain(c.get::<List<Media>>(RECENT)?.0))];
    for library in c.get::<List<Library>>("/api/libraries/mine")?.0 {
        if library.media_types.iter().any(|k| k.supported()) {
            let items = c.get::<List<Media>>(&format!("{RECENT}&libraryId={}", library.id))?.0;
            rows.push(row(2, &library.name, plain(items)));
        }
    }
    rows.retain(|r| !r.items.is_empty());
    Ok(rows)
}
