//! Audiobooks and podcasts: what their pages read, and the rules of listening to them.

use serde::Deserialize;
use serde_json::Value;

use crate::models::{Kind, Media, Person, lossy};
use crate::music::queue::Song;
use crate::playback::Chapter;

/// As the server names them.
pub const KINDS: &str = "book,podcast";
pub const SPEEDS: [f64; 9] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
/// The jumps of the web player.
pub const BACK: f64 = 15.0;
pub const FORWARD: f64 = 30.0;
const SLEEPS: [u32; 6] = [5, 10, 15, 30, 45, 60];
/// Past this far into a chapter, "previous" starts it again.
const RESTART: f64 = 3.0;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Book {
    pub subtitle: Option<String>,
    #[serde(deserialize_with = "lossy")]
    pub authors: Vec<Person>,
    /// One in a list, all of them on the book's own page.
    series: Value,
    /// Of a list only.
    #[serde(deserialize_with = "lossy")]
    formats: Vec<String>,
    #[serde(deserialize_with = "lossy")]
    pub editions: Vec<Edition>,
    pub progress: Option<Progress>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Edition {
    pub id: i64,
    pub item_id: Option<i64>,
    family: String,
    has_file: bool,
    pub title: Option<String>,
    label: Option<String>,
    language: Option<String>,
    pub cover_url: Option<String>,
    pub duration_seconds: Option<f64>,
    #[serde(deserialize_with = "lossy")]
    pub narrators: Vec<Person>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Progress {
    pub edition_id: i64,
    /// 0 to 1.
    pub progression: f64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Podcast {
    pub author: Option<String>,
    /// Newest first.
    #[serde(deserialize_with = "lossy")]
    pub episodes: Vec<Episode>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    pub item_id: i64,
    pub title: String,
    pub published_at: Option<String>,
    pub duration_seconds: Option<f64>,
    pub has_file: bool,
    pub position_seconds: Option<f64>,
    pub played: bool,
}

fn names(people: &[Person]) -> String {
    people.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// Days since 1970 of a `YYYY-MM-DD…` date.
pub fn day(date: &str) -> Option<i64> {
    let mut parts = date.get(..10)?.split('-').map(|p| p.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    Some(year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + day - 1 - 719_468)
}

impl Episode {
    /// Seconds heard of it, when it is started and not over.
    pub fn started(&self) -> Option<f64> {
        self.position_seconds.filter(|&at| at > 0.0 && !self.played)
    }

    /// Published in the last week and never heard; `today` as [`day`] counts.
    pub fn new_on(&self, today: i64) -> bool {
        let recent = self.published_at.as_deref().and_then(day).is_some_and(|d| today - d <= 7);
        recent && !self.played && self.position_seconds.unwrap_or(0.0) == 0.0
    }
}

impl Edition {
    /// What tells it from the others.
    pub fn name(&self) -> String {
        let narrators = Some(names(&self.narrators)).filter(|n| !n.is_empty());
        let own = self.label.clone().filter(|l| !l.is_empty()).or(narrators);
        own.or_else(|| self.title.clone()).or_else(|| self.language.clone()).unwrap_or_default()
    }
}

impl Book {
    /// "Name #2", of the first series it is in.
    pub fn series(&self) -> Option<String> {
        let first = self.series.get(0).unwrap_or(&self.series);
        let name = first["name"].as_str()?;
        Some(match first["positionLabel"].as_str() {
            Some(at) => format!("{name} #{at}"),
            None => first["position"].as_f64().map_or_else(|| name.into(), |at| format!("{name} #{at}")),
        })
    }

    /// The editions that can be listened to.
    pub fn audio(&self) -> impl Iterator<Item = &Edition> {
        self.editions.iter().filter(|e| e.family == "audio" && e.has_file && e.item_id.is_some())
    }

    /// The one last listened to, else the first.
    pub fn current(&self) -> Option<&Edition> {
        let last = self.progress.as_ref().map(|p| p.edition_id);
        self.audio().find(|e| Some(e.id) == last).or_else(|| self.audio().next())
    }
}

impl Media {
    /// Whether a row of a list has something to play: a book may only be read.
    pub fn heard(&self) -> bool {
        self.kind != Kind::Book || self.book.as_ref().is_some_and(|b| b.formats.iter().any(|f| f == "audio"))
    }

    /// Who wrote a book or makes a podcast.
    pub fn author(&self) -> String {
        match (&self.book, &self.podcast) {
            (Some(book), _) => names(&book.authors),
            (_, Some(podcast)) => podcast.author.clone().unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// An episode or an edition of this title as the player takes it; `None` when it has no file.
    pub fn song_of(&self, item: i64) -> Option<Song> {
        let song = Song { item, album: self.id, cover: self.poster_url.clone(), spoken: true, ..Song::default() };
        if let Some(book) = &self.book {
            let edition = book.audio().find(|e| e.item_id == Some(item))?;
            let cover = edition.cover_url.clone().or(song.cover.clone());
            let seconds = edition.duration_seconds.unwrap_or(0.0);
            let album_title = book.series().unwrap_or_default();
            return Some(Song { title: self.title.clone(), by: names(&book.authors), album_title, cover, seconds, ..song });
        }
        let episode = self.podcast.as_ref()?.episodes.iter().find(|e| e.item_id == item && e.has_file)?;
        let seconds = episode.duration_seconds.unwrap_or(0.0);
        Some(Song { title: episode.title.clone(), by: self.title.clone(), seconds, ..song })
    }
}

pub fn next_speed(now: f64) -> f64 {
    SPEEDS.into_iter().find(|&s| s > now).unwrap_or(SPEEDS[0])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sleep {
    Minutes(u32),
    /// Until the chapter is over.
    Chapter,
}

impl Sleep {
    /// The choice that follows `now`; `None` is off.
    pub fn after(now: Option<Self>) -> Option<Self> {
        match now {
            None => Some(Self::Minutes(SLEEPS[0])),
            Some(Self::Minutes(m)) => Some(SLEEPS.into_iter().find(|&s| s > m).map_or(Self::Chapter, Self::Minutes)),
            Some(Self::Chapter) => None,
        }
    }
}

/// The chapter holding `at`; a seek may land a hair before the start it aimed at.
pub fn chapter_at(chapters: &[Chapter], at: f64) -> Option<usize> {
    chapters.iter().rposition(|c| c.start_seconds <= at + 0.5)
}

pub fn next_chapter(chapters: &[Chapter], at: f64) -> Option<f64> {
    chapters.get(chapter_at(chapters, at).map_or(0, |i| i + 1)).map(|c| c.start_seconds)
}

pub fn previous_chapter(chapters: &[Chapter], at: f64) -> f64 {
    let Some(i) = chapter_at(chapters, at) else { return 0.0 };
    let i = if at - chapters[i].start_seconds > RESTART { i } else { i.saturating_sub(1) };
    chapters[i].start_seconds
}

/// One chapter per file, for a book whose files carry none.
pub(crate) fn part_chapters(parts: &[Value]) -> Vec<Chapter> {
    parts.iter().filter_map(|p| Some(Chapter { start_seconds: p["offsetS"].as_f64()?, title: None })).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn media(value: Value) -> Media {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_book_plays_its_audio_editions_only() {
        let book = media(json!({"id": 7, "title": "Dune", "type": "book", "posterUrl": "/p", "book": {
            "authors": [{"id": 1, "name": "Herbert"}], "series": [{"id": 2, "name": "Dune", "position": 1.0}],
            "progress": {"editionId": 12, "itemId": 112, "progression": 0.4},
            "editions": [
                {"id": 10, "itemId": 110, "family": "text", "hasFile": true},
                {"id": 11, "itemId": 111, "family": "audio", "hasFile": true, "narrators": [{"name": "Vance"}], "durationSeconds": 60},
                {"id": 12, "itemId": 112, "family": "audio", "hasFile": true, "coverUrl": "/c"},
                {"id": 13, "itemId": 113, "family": "audio", "hasFile": false}]}}));
        let info = book.book.as_ref().unwrap();
        assert_eq!(info.audio().map(|e| e.id).collect::<Vec<_>>(), [11, 12]);
        assert_eq!((info.current().unwrap().id, info.series()), (12, Some("Dune #1".into())));
        assert_eq!(info.audio().next().unwrap().name(), "Vance");
        let song = book.song_of(112).unwrap();
        assert_eq!((song.spoken, song.album, song.by.as_str(), song.cover.as_deref()), (true, 7, "Herbert", Some("/c")));
        assert_eq!(book.song_of(111).unwrap().seconds, 60.0);
        assert!(book.song_of(110).is_none() && book.song_of(113).is_none());

        let listed = |formats| media(json!({"id": 1, "title": "x", "type": "book", "book": {"formats": formats, "series": null}}));
        assert!(listed(json!(["text", "audio"])).heard() && !listed(json!(["text"])).heard());
    }

    #[test]
    fn an_episode_is_new_for_a_week_and_plays_with_its_file() {
        let show = media(json!({"id": 3, "title": "Show", "type": "podcast", "podcast": {"author": "Ann", "episodes": [
            {"itemId": 31, "title": "Two", "publishedAt": "2026-12-30T08:00:00.000Z", "hasFile": true, "positionSeconds": null},
            {"itemId": 30, "title": "One", "publishedAt": "2026-12-20T08:00:00.000Z", "hasFile": false, "positionSeconds": 12}]}}));
        let episodes = &show.podcast.as_ref().unwrap().episodes;
        let today = day("2027-01-02").unwrap();
        assert!(episodes[0].new_on(today) && !episodes[1].new_on(today));
        assert_eq!((episodes[0].started(), episodes[1].started()), (None, Some(12.0)));
        assert_eq!(show.song_of(31).map(|s| (s.by, s.title)), Some(("Show".into(), "Two".into())));
        assert!(show.song_of(30).is_none());
        assert_eq!((day("1970-01-01"), day("2000-03-01"), day("soon")), (Some(0), Some(11017), None));
    }

    #[test]
    fn chapters_speeds_and_sleep() {
        let chapters: Vec<Chapter> = [0.0, 30.0, 60.0].map(|start_seconds| Chapter { start_seconds, title: None }).to_vec();
        assert_eq!(
            (next_chapter(&chapters, 10.0), next_chapter(&chapters, 29.8), next_chapter(&chapters, 70.0)),
            (Some(30.0), Some(60.0), None)
        );
        assert_eq!(
            (previous_chapter(&chapters, 45.0), previous_chapter(&chapters, 31.0), previous_chapter(&chapters, 2.0)),
            (30.0, 0.0, 0.0)
        );
        assert_eq!((next_speed(1.0), next_speed(3.0)), (1.25, 0.5));
        let cycle: Vec<_> = std::iter::successors(Sleep::after(None), |&s| Sleep::after(Some(s))).collect();
        assert_eq!((cycle.len(), cycle[0], cycle[6]), (7, Sleep::Minutes(5), Sleep::Chapter));
        let parts = part_chapters(json!([{"offsetS": 0}, {"offsetS": 90.5}]).as_array().unwrap());
        assert_eq!(parts.iter().map(|c| c.start_seconds).collect::<Vec<_>>(), [0.0, 90.5]);
    }
}
