//! Music as the server gives it. An album is a `Media`, a track is an item of it.

pub mod lyrics;
pub mod player;
pub mod queue;

use std::collections::HashMap;

use serde::Deserialize;

use crate::api::{Client, Result, encode};
use crate::models::{List, Media, lossy};
use crate::remote::Listen;
use queue::{Queue, Song};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credit {
    pub id: i64,
    pub name: String,
    credited_name: Option<String>,
    join_phrase: Option<String>,
}

/// The artists on one line, as the release words it.
pub fn by(credits: &[Credit]) -> String {
    let mut line = String::new();
    for (i, credit) in credits.iter().enumerate() {
        line += credit.credited_name.as_ref().unwrap_or(&credit.name);
        if i + 1 < credits.len() {
            line += credit.join_phrase.as_deref().unwrap_or(", ");
        }
    }
    line
}

/// The music part of an album: `artists` everywhere, `release` and `tracks` on its own page only.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Album {
    #[serde(deserialize_with = "lossy")]
    pub artists: Vec<Credit>,
    pub release: Option<Release>,
    #[serde(deserialize_with = "lossy")]
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Release {
    pub album_gain: Option<f64>,
    pub album_peak: Option<f64>,
    pub cover_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub item_id: i64,
    pub title: String,
    #[serde(default)]
    pub has_file: bool,
    #[serde(default)]
    pub orphaned: bool,
    #[serde(default)]
    pub disc_number: i32,
    #[serde(default)]
    pub position: i32,
    pub duration_seconds: Option<f64>,
    pub gain: Option<f64>,
    pub peak: Option<f64>,
    #[serde(default, deserialize_with = "lossy")]
    pub artists: Vec<Credit>,
    #[serde(default)]
    pub favourite: bool,
    /// The album, outside of the album's own page.
    pub media_id: Option<i64>,
    pub album_title: Option<String>,
    pub poster_url: Option<String>,
    /// What of its stems there is, in a search on a server with karaoke.
    pub karaoke: Option<Stems>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Stems {
    pub state: String,
    pub progress: Option<f64>,
}

impl Track {
    pub fn playable(&self) -> bool {
        self.has_file && !self.orphaned
    }

    /// `None` when there is nothing to play.
    pub fn song(&self) -> Option<Song> {
        let album = self.media_id.filter(|_| self.playable())?;
        Some(Song {
            item: self.item_id,
            album,
            title: self.title.clone(),
            by: by(&self.artists),
            album_title: self.album_title.clone().unwrap_or_default(),
            cover: self.poster_url.clone(),
            seconds: self.duration_seconds.unwrap_or(0.0),
            gain: self.gain,
            peak: self.peak,
            spoken: false,
        })
    }
}

impl Media {
    pub fn cover(&self) -> Option<&String> {
        let release = self.album.as_ref().and_then(|a| a.release.as_ref());
        release.and_then(|r| r.cover_url.as_ref()).or(self.poster_url.as_ref())
    }

    /// The tracks of an album's page, each knowing its album.
    pub fn tracks(&self) -> Vec<Track> {
        let tracks = self.album.iter().flat_map(|a| a.tracks.clone());
        let whole =
            |t: Track| Track { media_id: Some(self.id), album_title: Some(self.title.clone()), poster_url: self.cover().cloned(), ..t };
        tracks.map(whole).collect()
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub id: i64,
    pub name: String,
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub album_count: usize,
}

/// `/api/persons/:id/discography`.
#[derive(Clone, Debug, Deserialize)]
pub struct Discography {
    pub artist: Profile,
    #[serde(default, deserialize_with = "lossy")]
    pub albums: Vec<Entry>,
    #[serde(default, deserialize_with = "lossy")]
    pub popular: Vec<Popular>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: i64,
    pub name: String,
    pub biography: Option<String>,
    pub image_url: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub media_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub primary_type: Option<String>,
    #[serde(default, deserialize_with = "lossy")]
    pub secondary_types: Vec<String>,
    pub poster_url: Option<String>,
    #[serde(default)]
    pub owned_track_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Album,
    Single,
    Compilation,
    Other,
}

impl Entry {
    /// The groups of the other Fliks apps: live albums, remixes and soundtracks go to `Other`.
    pub fn group(&self) -> Group {
        let kind = self.primary_type.as_deref().unwrap_or_default().to_ascii_lowercase();
        if self.secondary_types.iter().any(|t| t.eq_ignore_ascii_case("compilation")) {
            return Group::Compilation;
        }
        match kind.as_str() {
            "single" | "ep" => Group::Single,
            "album" if self.secondary_types.is_empty() => Group::Album,
            _ => Group::Other,
        }
    }
}

/// A song an artist is known for; `track` when the library has it.
#[derive(Clone, Debug, Deserialize)]
pub struct Popular {
    pub track: Option<Track>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub cover_image_url: Option<String>,
    /// `count` for a collection.
    #[serde(default, alias = "count")]
    pub item_count: usize,
    #[serde(default, deserialize_with = "lossy")]
    pub posters: Vec<String>,
    /// Its films follow one another by themselves.
    #[serde(default)]
    pub auto_play: bool,
    /// `video` on the account's queue.
    #[serde(default)]
    pub queue: Option<String>,
}

impl Playlist {
    pub fn is_queue(&self) -> bool {
        self.queue.as_deref() == Some("video")
    }

    /// Its own cover, else those of four albums, one address per line, else the first.
    pub fn picture(&self) -> Option<String> {
        let own = self.cover_image_url.clone();
        own.or_else(|| self.posters.get(..4).map(|four| four.join("\n"))).or_else(|| self.posters.first().cloned())
    }
}

/// A row of a playlist, which may also hold films. The row's own `itemId` is not the track's.
#[derive(Clone, Debug, Deserialize)]
pub struct PlaylistRow {
    pub track: Option<PlaylistTrack>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistTrack {
    item_id: i64,
    media_id: i64,
    title: String,
    #[serde(default, deserialize_with = "lossy")]
    artists: Vec<String>,
    album_title: Option<String>,
    poster_url: Option<String>,
    duration_seconds: Option<f64>,
    media_file_id: Option<i64>,
    gain: Option<f64>,
    peak: Option<f64>,
}

impl PlaylistRow {
    pub fn song(self) -> Option<Song> {
        let t = self.track.filter(|t| t.media_file_id.is_some())?;
        Some(Song {
            item: t.item_id,
            album: t.media_id,
            title: t.title,
            by: t.artists.join(", "),
            album_title: t.album_title.unwrap_or_default(),
            cover: t.poster_url,
            seconds: t.duration_seconds.unwrap_or(0.0),
            gain: t.gain,
            peak: t.peak,
            spoken: false,
        })
    }
}

/// What the library has for a search.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Found {
    #[serde(deserialize_with = "lossy")]
    pub artists: Vec<Artist>,
    #[serde(deserialize_with = "lossy")]
    pub albums: Vec<Media>,
    #[serde(deserialize_with = "lossy")]
    pub tracks: Vec<Track>,
}

/// `catalog=0`: only what can be played.
pub fn search(client: &Client, text: &str) -> Result<Found> {
    #[derive(Deserialize)]
    struct Answer {
        library: Found,
    }
    client.get::<Answer>(&format!("/api/music/search?catalog=0&q={}", encode(text))).map(|a| a.library)
}

/// Everything an artist plays, album by album; the other apps stop at the same thousand.
pub fn songs_of(client: &Client, artist: i64) -> Result<Vec<Song>> {
    const PAGE: usize = 200;
    let mut songs = Vec::new();
    for page in 1..=5 {
        let path = format!("/api/tracks?personId={artist}&sortBy=album&page={page}&limit={PAGE}");
        let List(tracks) = client.get::<List<Track>>(&path)?;
        songs.extend(tracks.iter().filter_map(Track::song));
        if tracks.len() < PAGE {
            break;
        }
    }
    Ok(songs)
}

/// What another app asks to play and the second it starts at. `None` when nothing from its current track on can be played.
pub fn asked(client: &Client, turn: u64, listen: &Listen) -> Result<Option<(Queue, f64)>> {
    if listen.spoken {
        let media = client.get_as::<Media>(turn, &format!("/api/media/{}", listen.album))?;
        let song = listen.items.get(listen.index).and_then(|&item| media.song_of(item));
        return Ok(song.and_then(|s| Queue::new(vec![s], 0)).map(|queue| (queue, listen.at)));
    }
    let songs: Vec<Option<Song>> = if listen.items.is_empty() {
        client.get_as::<Media>(turn, &format!("/api/media/{}", listen.album))?.tracks().iter().map(Track::song).collect()
    } else {
        let ids: Vec<String> = listen.items.iter().map(i64::to_string).collect();
        let List(tracks) = client.get_as::<List<Track>>(turn, &format!("/api/tracks?ids={}", ids.join(",")))?;
        let known: HashMap<i64, Song> = tracks.iter().filter_map(Track::song).map(|s| (s.item, s)).collect();
        listen.items.iter().map(|id| known.get(id).cloned()).collect()
    };
    let at = songs.iter().take(listen.index).flatten().count();
    // The position is that of the current track, not of the one played in its place.
    let from = if songs.get(listen.index).is_some_and(Option::is_some) { listen.at } else { 0.0 };
    let songs: Vec<Song> = songs.into_iter().flatten().collect();
    if at == songs.len() {
        return Ok(None);
    }
    Ok(Queue::adopt(songs, at, listen.shuffled, listen.repeat).map(|queue| (queue, from)))
}

/// Songs drawn from a whole library: all of a small one, a few places in a large one.
pub fn any(client: &Client, library: i64) -> Result<Vec<Song>> {
    const PAGE: usize = 100;
    const PAGES: usize = 10;
    let page = |page: usize, limit: usize| client.get::<List<Track>>(&format!("/api/tracks?libraryId={library}&page={page}&limit={limit}"));
    let mut pages: Vec<usize> = (1..=last(|n| Ok(!page((n - 1) * PAGE + 1, 1)?.0.is_empty()))?).collect();
    while pages.len() > PAGES {
        pages.swap_remove(queue::random(pages.len()));
    }
    let mut songs = Vec::new();
    for n in pages {
        songs.extend(page(n, PAGE)?.0.iter().filter_map(Track::song));
    }
    Ok(songs)
}

/// The last page that has something, 0 for none: the server does not tell how many there are.
fn last(has: impl Fn(usize) -> Result<bool>) -> Result<usize> {
    let (mut low, mut high) = (0, 1);
    while has(high)? {
        (low, high) = (high, high * 2);
    }
    while high - low > 1 {
        let middle = (low + high) / 2;
        if has(middle)? { low = middle } else { high = middle }
    }
    Ok(low)
}

/// `episodeId` is the name this route gives the track; without it the album would be liked.
pub fn like(client: &Client, song: &Song, on: bool) -> Result<()> {
    let body = serde_json::json!({"mediaId": song.album, "episodeId": song.item});
    client.call(if on { "POST" } else { "DELETE" }, "/api/likes", &body)
}

#[cfg(test)]
mod tests;
