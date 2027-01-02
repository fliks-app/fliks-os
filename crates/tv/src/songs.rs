//! Songs under each other. Only those in view are given to the page, however long the list.

use std::rc::Rc;

use fliks_core::music::queue;
use fliks_core::playback::Chapter;
use slint::VecModel;

use crate::Song;
use crate::draw::{self, slots, sync};
use crate::images::Images;

/// A song, with the cover of its album or with its number, and the name of a disc.
pub const WITH_COVER: f32 = 92.0;
const NUMBERED: f32 = 80.0;
const DISC: f32 = 60.0;

#[derive(Default)]
pub struct Line<'a> {
    pub item: i64,
    pub number: i32,
    /// Set on the first song of each disc.
    pub disc: i32,
    pub title: &'a str,
    pub by: String,
    pub album: &'a str,
    pub cover: Option<&'a str>,
    pub seconds: f64,
    pub missing: bool,
    /// Of an episode: year, month and day.
    pub date: Option<(i32, i32, i32)>,
    /// `seconds` are what is left to hear.
    pub left: bool,
    pub progress: f32,
    pub fresh: bool,
    pub played: bool,
}

impl<'a> Line<'a> {
    /// The chapter `i` of a book, told apart by its place.
    pub fn chapter(i: usize, chapter: &'a Chapter) -> Self {
        let title = chapter.title.as_deref().unwrap_or_default();
        Self { item: i as i64, number: i as i32 + 1, title, seconds: chapter.start_seconds, ..Self::default() }
    }
}

impl<'a> From<&'a queue::Song> for Line<'a> {
    fn from(s: &'a queue::Song) -> Self {
        Self {
            item: s.item,
            title: &s.title,
            by: s.by.clone(),
            album: &s.album_title,
            cover: s.cover.as_deref(),
            seconds: s.seconds,
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub struct SongList {
    pub songs: Rc<VecModel<Song>>,
    pub scroll: f32,
}

/// Where the songs are: `discs` are those under the name of a disc.
struct Places<'a> {
    pitch: f32,
    discs: &'a [usize],
}

impl Places<'_> {
    fn top(&self, i: usize) -> f32 {
        i as f32 * self.pitch + self.discs.iter().filter(|&&d| d <= i).count() as f32 * DISC
    }

    /// The focused song stays in the middle, and the first one shown is whole.
    fn scroll(&self, at: usize, count: usize, room: f32) -> f32 {
        let end = (self.top(count.saturating_sub(1)) + self.pitch - room).max(0.0);
        let wanted = (self.top(at) - (room - self.pitch) / 2.0).max(0.0);
        let whole = (0..count).map(|i| if self.discs.contains(&i) { self.top(i) - DISC } else { self.top(i) }).find(|&y| y >= wanted);
        whole.unwrap_or(wanted).min(end)
    }
}

impl SongList {
    /// `room` is the height the list has; `now` the item that plays.
    #[allow(clippy::too_many_arguments)]
    pub fn draw<'a>(
        &mut self,
        images: &mut Images,
        count: usize,
        line: impl Fn(usize) -> Line<'a>,
        discs: &[usize],
        (at, focused): (usize, bool),
        room: f32,
        covers: bool,
        now: Option<i64>,
    ) {
        let places = Places { pitch: if covers { WITH_COVER } else { NUMBERED }, discs };
        self.scroll = places.scroll(at, count, room);
        let window = (room / places.pitch) as usize + 8;
        let first = (0..count).find(|&i| places.top(i) + places.pitch > self.scroll).unwrap_or(0).saturating_sub(3);
        let songs = slots(first, count, window).into_iter().map(|index| {
            let Some(i) = index else { return Song::default() };
            let (l, y) = (line(i), places.top(i));
            let (image, loaded) = draw::ready(images, l.cover.filter(|_| covers).map(|url| draw::cover(url, 68, 10)));
            Song {
                number: l.number,
                disc: l.disc,
                title: l.title.into(),
                by: l.by.into(),
                album: l.album.into(),
                time: if l.left { format!("−{}", draw::time(l.seconds)).into() } else { draw::time(l.seconds).into() },
                image,
                loaded,
                now: now == Some(l.item),
                missing: l.missing,
                y,
                shown: true,
                focused: focused && i == at,
                year: l.date.map_or(0, |d| d.0),
                month: l.date.map_or(0, |d| d.1),
                day: l.date.map_or(0, |d| d.2),
                fresh: l.fresh,
                played: l.played,
                progress: l.progress,
            }
        });
        sync(&self.songs, songs.collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_focused_song_is_always_whole() {
        for discs in [&[][..], &[0, 9, 30]] {
            let places = Places { pitch: NUMBERED, discs };
            assert_eq!(places.scroll(0, 40, 900.0), 0.0);
            for at in 0..40 {
                let scroll = places.scroll(at, 40, 900.0);
                assert!(places.top(at) >= scroll && places.top(at) + NUMBERED <= scroll + 900.0, "{at}");
            }
            assert_eq!(places.scroll(39, 40, 900.0), places.top(39) + NUMBERED - 900.0, "nothing under the last");
            assert_eq!(places.scroll(3, 4, 900.0), 0.0, "everything fits");
        }
    }
}
