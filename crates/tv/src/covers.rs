//! Albums, artists and playlists as pictures with a name, in a grid or in one row.

use std::rc::Rc;

use fliks_core::models::{Media, Person};
use fliks_core::music::queue::Song;
use fliks_core::music::{Artist, Entry, Playlist, by};
use fliks_system::tvs::TvApp;
use slint::VecModel;

use crate::draw::{self, sync};
use crate::images::{Fit, Images, Spec};
use crate::pages::MARGIN;
use crate::{Cover, CoverKind, Standing, tiles};

/// What a picture says of its album, artist, playlist or song.
#[derive(Default)]
pub struct Thing {
    pub title: String,
    pub sub: String,
    /// How many songs, instead of `sub`.
    pub count: Option<usize>,
    pub picture: Option<String>,
    /// Of a TV channel, in place of a picture.
    pub number: String,
    pub now: bool,
    pub standing: Standing,
}

impl From<&Media> for Thing {
    fn from(m: &Media) -> Self {
        let sub = m.album.as_ref().map(|a| by(&a.artists)).unwrap_or_default();
        Self { title: m.title.clone(), sub, picture: m.cover().cloned(), ..Self::default() }
    }
}

impl From<&TvApp> for Thing {
    fn from(a: &TvApp) -> Self {
        match a.id.strip_prefix("channel/") {
            Some(number) => Self { title: a.title.clone(), number: number.into(), ..Self::default() },
            None => Self { title: a.title.clone(), picture: Some(tiles::url(a)), ..Self::default() },
        }
    }
}

impl From<&Artist> for Thing {
    fn from(a: &Artist) -> Self {
        Self { title: a.name.clone(), picture: a.avatar_url.clone(), ..Self::default() }
    }
}

impl From<&Person> for Thing {
    fn from(p: &Person) -> Self {
        Self { title: p.name.clone(), picture: p.avatar_url.clone(), ..Self::default() }
    }
}

impl From<&Playlist> for Thing {
    fn from(p: &Playlist) -> Self {
        Self { title: p.name.clone(), count: Some(p.item_count), picture: p.picture(), ..Self::default() }
    }
}

impl From<&Entry> for Thing {
    fn from(e: &Entry) -> Self {
        let sub = e.year.map(|y| y.to_string()).unwrap_or_default();
        Self { title: e.title.clone(), sub, picture: e.poster_url.clone(), ..Self::default() }
    }
}

impl From<&Song> for Thing {
    fn from(s: &Song) -> Self {
        Self { title: s.title.clone(), sub: s.by.clone(), picture: s.cover.clone(), ..Self::default() }
    }
}

/// `width` is the picture's; the caller gives the place and the focus.
pub fn cover(images: &mut Images, thing: Thing, kind: CoverKind, width: f32) -> Cover {
    let width = width.round() as u32;
    let radius = if kind == CoverKind::Round { width / 2 } else { 14 };
    let spec = |url| match kind {
        CoverKind::Poster => Spec::new(url, width, width * 3 / 2, Fit::Cover(radius)),
        _ => draw::cover(url, width, radius),
    };
    let (image, loaded) = draw::ready(images, thing.picture.as_deref().map(spec));
    Cover {
        title: thing.title.into(),
        sub: thing.sub.into(),
        count: thing.count.map_or(-1, |n| n as i32),
        image,
        loaded,
        number: thing.number.into(),
        now: thing.now,
        standing: thing.standing,
        shown: true,
        ..Cover::default()
    }
}

#[derive(Default)]
pub struct CoverShelf {
    pub covers: Rc<VecModel<Cover>>,
    pub scroll: f32,
}

/// The picture, and from one item to the next.
fn widths(kind: CoverKind) -> (f32, f32) {
    match kind {
        CoverKind::Cover | CoverKind::Poster => (220.0, 248.0),
        CoverKind::Round => (200.0, 228.0),
        CoverKind::Song => (104.0, 482.0),
    }
}

/// The row stops when its last item touches the right margin; `edge` is what that item lacks of `pitch`.
fn scroll(at: usize, count: usize, pitch: f32, edge: f32, room: f32) -> f32 {
    (at as f32 * pitch).min((count as f32 * pitch - edge - room).max(0.0))
}

impl CoverShelf {
    pub fn draw(
        &mut self,
        images: &mut Images,
        kind: CoverKind,
        things: impl ExactSizeIterator<Item = Thing>,
        at: usize,
        focused: bool,
        page: f32,
    ) {
        let (width, pitch) = widths(kind);
        let room = page - 2.0 * MARGIN;
        self.scroll = scroll(at, things.len(), pitch, if kind == CoverKind::Song { 22.0 } else { 28.0 }, room);
        let covers = things.enumerate().map(|(i, thing)| {
            let x = i as f32 * pitch;
            let left = x - self.scroll;
            if left < -room || left > room + 5.0 * pitch {
                return Cover { x, count: -1, ..Cover::default() };
            }
            Cover { x, focused: focused && i == at, ..cover(images, thing, kind, width) }
        });
        sync(&self.covers, covers.collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_item_ends_at_the_margin() {
        assert_eq!(scroll(1, 20, 248.0, 28.0, 1728.0), 248.0);
        assert_eq!(scroll(19, 20, 248.0, 28.0, 1728.0), 19.0 * 248.0 + 220.0 - 1728.0);
        assert_eq!(scroll(2, 3, 248.0, 28.0, 1728.0), 0.0, "everything fits");
    }
}
