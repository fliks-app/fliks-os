use fliks_core::api::{Client, Result};
use fliks_core::focus::Key;
use fliks_core::models::{Likes, List, Media};
use fliks_core::music::queue::{Queue, Song};
use fliks_core::music::{Playlist, PlaylistRow, Track, by};
use slint::ComponentHandle;

use super::{Cmd, Cx, Page};
use crate::draw;
use crate::images::Spec;
use crate::songs::{Line, SongList, WITH_COVER};
use crate::{AppWindow, Card, DiscData, Screen};

/// The height the songs have.
const ROOM: f32 = 900.0;
/// The songs that fit in it.
const SHOWN: usize = (ROOM / WITH_COVER) as usize;

/// An album, or a playlist.
pub struct DiscPage {
    id: i64,
    playlist: bool,
    title: String,
    by: String,
    year: i32,
    cover: Option<String>,
    tracks: Vec<Row>,
    /// The songs under the name of a disc, when there are several.
    discs: Vec<usize>,
    liked: bool,
    loaded: bool,
    button: usize,
    on_songs: bool,
    at: usize,
    songs: SongList,
}

/// One line; `song` is missing when it cannot be played.
struct Row {
    item: i64,
    disc: i32,
    number: i32,
    title: String,
    by: String,
    album: String,
    cover: Option<String>,
    seconds: f64,
    song: Option<Song>,
}

impl Row {
    fn of_album(track: Track, artists: &str) -> Self {
        // Said only when it is not the artist of the album.
        let by = Some(by(&track.artists)).filter(|by| by != artists).unwrap_or_default();
        Self {
            item: track.item_id,
            disc: track.disc_number,
            number: track.position,
            by,
            album: String::new(),
            cover: None,
            seconds: track.duration_seconds.unwrap_or(0.0),
            song: track.song(),
            title: track.title,
        }
    }

    fn of_playlist(song: Song) -> Self {
        Self {
            item: song.item,
            disc: 0,
            number: 0,
            title: song.title.clone(),
            by: song.by.clone(),
            album: song.album_title.clone(),
            cover: song.cover.clone(),
            seconds: song.seconds,
            song: Some(song),
        }
    }
}

/// The first song of each disc, when there are several.
fn discs(tracks: &[Row]) -> Vec<usize> {
    let starts: Vec<usize> = (0..tracks.len()).filter(|&i| i == 0 || tracks[i].disc != tracks[i - 1].disc).collect();
    if starts.len() > 1 { starts } else { Vec::new() }
}

impl DiscPage {
    pub fn album(media: Media) -> Self {
        let artists = media.album.as_ref().map(|a| by(&a.artists)).unwrap_or_default();
        Self::new(media.id, false, media.title.clone(), artists, media.cover().cloned())
    }

    pub fn playlist(list: Playlist) -> Self {
        Self::new(list.id, true, list.name.clone(), String::new(), list.picture())
    }

    fn new(id: i64, playlist: bool, title: String, by: String, cover: Option<String>) -> Self {
        Self {
            id,
            playlist,
            title,
            by,
            year: 0,
            cover,
            tracks: Vec::new(),
            discs: Vec::new(),
            liked: false,
            loaded: false,
            button: 0,
            on_songs: false,
            at: 0,
            songs: SongList::default(),
        }
    }

    fn set(&mut self, tracks: Vec<Row>) {
        self.discs = discs(&tracks);
        self.tracks = tracks;
        self.at = self.at.min(self.tracks.len().saturating_sub(1));
        self.loaded = true;
    }

    fn songs(&self) -> Vec<Song> {
        self.tracks.iter().filter_map(|t| t.song.clone()).collect()
    }

    fn move_to(&mut self, key: Key) {
        let last = if self.playlist { 1 } else { 2 };
        match key {
            Key::Up if self.on_songs && self.at == 0 => self.on_songs = false,
            Key::Up if self.on_songs => self.at -= 1,
            Key::Down if self.on_songs => self.at = (self.at + 1).min(self.tracks.len() - 1),
            Key::Down => self.on_songs = true,
            Key::Rewind if self.on_songs => self.at = self.at.saturating_sub(SHOWN),
            Key::Forward if self.on_songs => self.at = (self.at + SHOWN).min(self.tracks.len() - 1),
            Key::Left if self.on_songs => self.on_songs = false,
            Key::Left => self.button = self.button.saturating_sub(1),
            Key::Right if self.button < last && !self.on_songs => self.button += 1,
            Key::Right => self.on_songs = true,
            _ => {}
        }
    }

    fn button(&mut self, cx: &mut Cx) {
        match self.button {
            0 => cx.cmds.push(Cmd::Listen(Queue::new(self.songs(), 0))),
            1 => cx.cmds.push(Cmd::Listen(Queue::mixed(self.songs()))),
            _ => {
                cx.like(self.id, !self.liked, |page: &mut Self| &mut page.liked);
            }
        }
    }

    fn play(&self, cx: &mut Cx) {
        // The list starts at this song, among those that can be played.
        let before = self.tracks[..self.at].iter().filter(|t| t.song.is_some()).count();
        if self.tracks[self.at].song.is_some() {
            cx.cmds.push(Cmd::Song(Queue::new(self.songs(), before)));
        }
    }
}

impl Page for DiscPage {
    fn screen(&self) -> Screen {
        Screen::Disc
    }

    fn load(&mut self, cx: &mut Cx) {
        let id = self.id;
        // Read again, a failure leaves the songs shown.
        if self.playlist {
            let work = move |c: &Client| c.get::<List<PlaylistRow>>(&format!("/api/playlists/{id}/items"));
            let done = |page: &mut Self, _: &mut Cx, List(rows): List<PlaylistRow>| {
                page.set(rows.into_iter().filter_map(PlaylistRow::song).map(Row::of_playlist).collect());
            };
            return if self.loaded { cx.extra(work, done) } else { cx.fetch(work, done) };
        }
        let work = move |c: &Client| album(c, id);
        let done = |page: &mut Self, _: &mut Cx, (media, liked): (Media, bool)| {
            page.title.clone_from(&media.title);
            page.by = media.album.as_ref().map(|a| by(&a.artists)).unwrap_or_default();
            page.year = media.year.unwrap_or(0);
            page.cover = media.cover().cloned();
            page.liked = liked;
            page.set(media.tracks().into_iter().map(|t| Row::of_album(t, &page.by)).collect());
        };
        if self.loaded { cx.extra(work, done) } else { cx.fetch(work, done) }
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
    }

    fn plays(&self) -> bool {
        !self.tracks.is_empty()
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            _ if self.tracks.is_empty() => {}
            Key::PlayPause if self.on_songs => self.play(cx),
            Key::PlayPause => cx.cmds.push(Cmd::Listen(Queue::new(self.songs(), 0))),
            Key::Ok if self.on_songs => self.play(cx),
            Key::Ok => self.button(cx),
            _ => self.move_to(key),
        }
    }

    fn picture(&self, _size: (f32, f32)) -> Option<Spec> {
        self.cover.as_deref().map(draw::glow)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<DiscData>();
        let now = cx.song().map(|s| s.item);
        let (image, loaded) = draw::ready(&mut cx.images, self.cover.as_deref().map(|url| draw::cover(url, 540, 18)));
        data.set_cover(Card { title: self.title.as_str().into(), image, loaded, ..Card::default() });
        data.set_title(self.title.as_str().into());
        data.set_by(self.by.as_str().into());
        data.set_year(self.year);
        data.set_count(self.tracks.len() as i32);
        data.set_minutes(draw::minutes(self.tracks.iter().map(|t| t.seconds).sum()));
        data.set_liked(self.liked);
        data.set_loaded(self.loaded);
        data.set_button(if self.on_songs || !cx.focused { -1 } else { self.button as i32 });
        let line = |i: usize| {
            let t = &self.tracks[i];
            Line {
                item: t.item,
                number: t.number,
                disc: if self.discs.contains(&i) { t.disc } else { 0 },
                title: &t.title,
                by: t.by.clone(),
                album: &t.album,
                cover: t.cover.as_deref(),
                seconds: t.seconds,
                missing: t.song.is_none(),
                ..Line::default()
            }
        };
        let focus = (self.at, self.on_songs && cx.focused);
        self.songs.draw(&mut cx.images, self.tracks.len(), line, &self.discs, focus, ROOM, self.playlist, now);
        data.set_songs(self.songs.songs.clone().into());
        data.set_scroll(self.songs.scroll);
    }
}

fn album(c: &Client, id: i64) -> Result<(Media, bool)> {
    Ok((c.get(&format!("/api/media/{id}"))?, c.get::<Likes>(&format!("/api/likes/state/{id}"))?.media))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_several_discs_are_named() {
        let on = |disc| Row { disc, ..Row::of_playlist(Song::default()) };
        assert_eq!(discs(&[on(1), on(1), on(2), on(2), on(3)]), [0, 2, 4]);
        assert!(discs(&[on(1), on(1)]).is_empty() && discs(&[]).is_empty());
    }

    #[test]
    fn rewind_and_forward_move_by_a_screen_of_songs() {
        let mut page = DiscPage::new(0, true, String::new(), String::new(), None);
        page.set((0..20).map(|_| Row::of_playlist(Song::default())).collect());
        let mut press = |key| {
            page.move_to(key);
            page.at
        };
        press(Key::Down);
        assert_eq!([Key::Forward, Key::Forward, Key::Forward, Key::Rewind].map(&mut press), [SHOWN, 2 * SHOWN, 19, 19 - SHOWN]);
    }

    #[test]
    fn down_from_the_buttons_keeps_the_song() {
        let mut page = DiscPage::new(0, true, String::new(), String::new(), None);
        page.set((0..3).map(|_| Row::of_playlist(Song::default())).collect());
        for key in [Key::Down, Key::Down, Key::Down, Key::Left, Key::Down] {
            page.move_to(key);
        }
        assert_eq!((page.on_songs, page.at), (true, 2));
    }

    #[test]
    fn down_reaches_the_songs_and_up_the_buttons() {
        let mut page = DiscPage::new(0, true, String::new(), String::new(), None);
        page.set(vec![Row::of_playlist(Song::default()), Row::of_playlist(Song::default())]);
        let mut press = |key| {
            page.move_to(key);
            (page.on_songs, page.at)
        };
        assert_eq!([Key::Down, Key::Down, Key::Down].map(&mut press), [(true, 0), (true, 1), (true, 1)]);
        assert_eq!([Key::Up, Key::Up, Key::Up].map(&mut press), [(true, 0), (false, 0), (false, 0)]);
    }
}
