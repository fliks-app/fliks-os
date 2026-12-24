use std::rc::Rc;

use fliks_core::api::Client;
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Kind, Media};
use fliks_core::music::queue::{Queue, Song};
use fliks_core::music::{self, Artist, Discography, Entry, Group};
use slint::{ComponentHandle, VecModel};

use super::{Cmd, Cx, Page, title};
use crate::covers::{CoverShelf, Thing};
use crate::draw::sync;
use crate::images::{Fit, Spec};
use crate::{AppWindow, ArtistData, ArtistGroup, ArtistRow, CoverKind, Meta, Screen};

/// Where the rows start, and where the focused one goes.
const ROWS: f32 = 616.0;
const HIGH: f32 = 56.0;
/// A row of songs and a row of albums, with their heading and the space under them.
const SONGS: f32 = 60.0 + 104.0 + 50.0;
const ALBUMS: f32 = 70.0 + 296.0 + 44.0;

pub struct ArtistPage {
    artist: Artist,
    biography: String,
    albums: usize,
    popular: Vec<Song>,
    groups: Vec<(ArtistGroup, Vec<Entry>)>,
    /// Row 0: the buttons.
    focus: Focus,
    /// The last button that asked for music.
    asked: usize,
    loaded: bool,
    shelves: Vec<CoverShelf>,
    rows: Rc<VecModel<ArtistRow>>,
}

impl ArtistPage {
    pub fn new(artist: Artist) -> Self {
        Self {
            artist,
            biography: String::new(),
            albums: 0,
            popular: Vec::new(),
            groups: Vec::new(),
            focus: Focus::new(&[2], Vertical::Remember),
            asked: 0,
            loaded: false,
            shelves: Vec::new(),
            rows: Rc::default(),
        }
    }

    fn set(&mut self, found: Discography) {
        let artist = found.artist;
        self.artist.name = artist.name;
        self.artist.avatar_url = artist.image_url.or(artist.avatar_url).or(self.artist.avatar_url.take());
        self.biography = artist.biography.unwrap_or_default();
        self.popular = found.popular.iter().filter_map(|p| p.track.as_ref()?.song()).collect();
        let owned: Vec<Entry> = found.albums.into_iter().filter(|a| a.media_id.is_some() && a.owned_track_count > 0).collect();
        self.albums = owned.len();
        let groups = [
            (Group::Album, ArtistGroup::Albums),
            (Group::Single, ArtistGroup::Singles),
            (Group::Compilation, ArtistGroup::Compilations),
            (Group::Other, ArtistGroup::Others),
        ];
        let of = |group| owned.iter().filter(|a| a.group() == group).cloned().collect::<Vec<_>>();
        self.groups = groups.map(|(group, shown)| (shown, of(group))).into_iter().filter(|(_, albums)| !albums.is_empty()).collect();
        self.loaded = true;
        let songs = Some(self.popular.len()).filter(|&n| n > 0);
        self.focus.resize(&[2].into_iter().chain(songs).chain(self.groups.iter().map(|g| g.1.len())).collect::<Vec<_>>());
    }

    /// The group under the focus; `None` for the popular songs.
    fn group(&self) -> Option<&Vec<Entry>> {
        let row = self.focus.row().checked_sub(1 + usize::from(!self.popular.is_empty()))?;
        self.groups.get(row).map(|g| &g.1)
    }

    fn ok(&mut self, cx: &mut Cx) {
        let col = self.focus.col();
        if self.focus.row() == 0 {
            let id = self.artist.id;
            self.asked = col;
            return cx.listen::<Self>(col == 1, move |c| music::songs_of(c, id));
        }
        let Some(albums) = self.group() else { return cx.cmds.push(Cmd::Listen(Queue::new(self.popular.clone(), col))) };
        if let Some((entry, id)) = albums.get(col).and_then(|e| Some((e, e.media_id?))) {
            let media =
                Media { id, title: entry.title.clone(), kind: Kind::Album, poster_url: entry.poster_url.clone(), ..Media::default() };
            cx.cmds.push(Cmd::Open(title(media)));
        }
    }
}

impl Page for ArtistPage {
    fn screen(&self) -> Screen {
        Screen::Artist
    }

    fn load(&mut self, cx: &mut Cx) {
        let path = format!("/api/persons/{}/discography", self.artist.id);
        let work = move |c: &Client| c.get(&path);
        let done = |page: &mut Self, _: &mut Cx, found| page.set(found);
        if self.loaded { cx.extra(work, done) } else { cx.fetch(work, done) }
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
    }

    fn plays(&self) -> bool {
        self.loaded
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            _ if !self.loaded => {}
            Key::Ok | Key::PlayPause => self.ok(cx),
            _ => drop(self.focus.press(key)),
        }
    }

    fn picture(&self, (width, height): (f32, f32)) -> Option<Spec> {
        // The rows cover the whole page once they have focus.
        let url = self.artist.avatar_url.as_deref().filter(|_| self.focus.row() == 0)?;
        Some(Spec::new(url, 1920, (1920.0 * height / width).round() as u32, Fit::Backdrop))
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<ArtistData>();
        let focus = self.focus.row();
        let now = cx.song().map(|s| s.item);
        data.set_loaded(self.loaded);
        data.set_meta(Meta {
            title: self.artist.name.as_str().into(),
            show_title: true,
            overview: self.biography.as_str().into(),
            ..Meta::default()
        });
        data.set_albums(self.albums as i32);
        data.set_busy(if cx.sought.by(cx.id) { self.asked as i32 } else { -1 });
        data.set_button(if focus == 0 && cx.focused { self.focus.col() as i32 } else { -1 });
        let songs = usize::from(!self.popular.is_empty());
        self.shelves.resize_with(songs + self.groups.len(), CoverShelf::default);
        let width = cx.size().0;
        let mut y = ROWS;
        let mut raised = 0.0;
        let mut rows = Vec::with_capacity(self.shelves.len());
        for (r, shelf) in self.shelves.iter_mut().enumerate() {
            let here = focus == r + 1;
            let (at, focused) = (self.focus.col_of(r + 1), here && cx.focused);
            let group = r.checked_sub(songs).map(|g| &self.groups[g]);
            if let Some((_, albums)) = group {
                shelf.draw(&mut cx.images, CoverKind::Cover, albums.iter().map(Thing::from), at, focused, width);
            } else {
                let things = self.popular.iter().map(|s| Thing { now: now == Some(s.item), sub: s.album_title.clone(), ..Thing::from(s) });
                shelf.draw(&mut cx.images, CoverKind::Song, things, at, focused, width);
            }
            if here {
                raised = y - HIGH;
            }
            rows.push(ArtistRow {
                group: group.map_or(ArtistGroup::Popular, |g| g.0),
                covers: shelf.covers.clone().into(),
                scroll: shelf.scroll,
                y,
                dim: focus > 0 && !here,
                gone: r + 1 < focus,
            });
            y += if group.is_some() { ALBUMS } else { SONGS };
        }
        sync(&self.rows, rows);
        data.set_raised(raised);
        data.set_rows(self.rows.clone().into());
    }
}
