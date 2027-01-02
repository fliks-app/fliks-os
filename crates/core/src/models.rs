//! Only the fields the screens read. Unknown fields are ignored, unknown kinds have a case.

use serde::{Deserialize, Deserializer};

use crate::music::Album;
use crate::spoken::{Book, Podcast};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Series,
    Album,
    Book,
    Podcast,
    #[default]
    #[serde(other)]
    Other,
}

impl Kind {
    pub fn supported(self) -> bool {
        self != Kind::Other
    }

    pub fn video(self) -> bool {
        matches!(self, Kind::Movie | Kind::Series)
    }

    /// Its picture is square, as a record's.
    pub fn square(self) -> bool {
        matches!(self, Kind::Album | Kind::Book | Kind::Podcast)
    }
}

/// A row that cannot be read is dropped, the others survive.
pub(crate) fn lossy<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let rows = Option::<Vec<serde_json::Value>>::deserialize(d)?.unwrap_or_default();
    Ok(rows.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

#[derive(Clone, Debug)]
pub struct List<T>(pub Vec<T>);

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for List<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        lossy(d).map(List)
    }
}

#[derive(Debug, Deserialize)]
#[serde(bound = "T: serde::de::DeserializeOwned")]
pub struct Page<T> {
    #[serde(deserialize_with = "lossy")]
    pub data: Vec<T>,
    #[serde(default)]
    pub total: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueItem {
    pub media_id: i64,
    pub media_title: String,
    #[serde(default)]
    pub media_type: Kind,
    pub episode_id: Option<i64>,
    /// The version that was playing.
    pub media_file_id: Option<i64>,
    pub episode_label: Option<String>,
    pub poster_url: Option<String>,
    pub fanart_url: Option<String>,
    #[serde(default)]
    pub position_seconds: f64,
    #[serde(default)]
    pub duration_seconds: f64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub id: i64,
    pub name: String,
    #[serde(default, deserialize_with = "lossy")]
    pub media_types: Vec<Kind>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Genre {
    pub genre: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Media {
    pub id: i64,
    pub title: String,
    #[serde(rename = "type", default)]
    pub kind: Kind,
    pub year: Option<i32>,
    pub rating: Option<f32>,
    pub runtime: Option<i32>,
    pub overview: Option<String>,
    #[serde(default, deserialize_with = "lossy")]
    pub genres: Vec<String>,
    pub poster_url: Option<String>,
    pub fanart_url: Option<String>,
    pub logo_url: Option<String>,
    #[serde(default, deserialize_with = "lossy")]
    pub seasons: Vec<Season>,
    #[serde(default, deserialize_with = "lossy")]
    pub files: Vec<File>,
    pub album: Option<Album>,
    pub book: Option<Book>,
    pub podcast: Option<Podcast>,
    /// Sent with the lists only, for the account asking.
    #[serde(default)]
    pub watched: bool,
    #[serde(default)]
    pub progress_percent: f32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct File {
    /// Sent with a title's own answer, not with the lists.
    pub id: Option<i64>,
    pub episode_id: Option<i64>,
    pub stream_info: Option<Streams>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Streams {
    #[serde(default, deserialize_with = "lossy")]
    pub video: Vec<Video>,
    #[serde(default, deserialize_with = "lossy")]
    pub audio: Vec<Audio>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Video {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub hdr_format: Option<String>,
    pub dv_profile: Option<i32>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Audio {
    pub channels: Option<u32>,
}

impl Media {
    /// The file of a film or an episode that has no other version.
    pub fn only_file(&self, episode: Option<i64>) -> Option<i64> {
        let mut files = self.files.iter().filter(|f| f.episode_id == episode);
        files.next().filter(|_| files.next().is_none())?.id
    }

    /// What its first file offers, in the words written on boxes: 4K, HDR10, 5.1.
    pub fn tags(&self) -> Vec<String> {
        let Some(streams) = self.files.first().and_then(|f| f.stream_info.as_ref()) else { return Vec::new() };
        let video = streams.video.first().cloned().unwrap_or_default();
        // Either side: a wide film has fewer lines, an old one fewer columns.
        let size = |w, h| video.width.unwrap_or(0) >= w || video.height.unwrap_or(0) >= h;
        let picture = if size(3200, 1800) {
            Some("4K")
        } else if size(1800, 1000) {
            Some("1080p")
        } else {
            None
        };
        let range = if video.dv_profile.is_some() { Some("Dolby Vision".into()) } else { video.hdr_format };
        let sound = match streams.audio.iter().filter_map(|a| a.channels).max() {
            Some(8..) => Some("7.1"),
            Some(6..) => Some("5.1"),
            _ => None,
        };
        picture.map(String::from).into_iter().chain(range).chain(sound.map(String::from)).collect()
    }
}

/// Someone who made or plays in a title.
#[derive(Clone, Debug, Deserialize)]
pub struct Credit {
    pub person: Person,
    /// Only for those behind the camera.
    pub job: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub avatar_url: Option<String>,
    /// Every trade they are credited for on this server; none for a musician or an author.
    #[serde(default, deserialize_with = "lossy")]
    pub departments: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Season {
    #[serde(default)]
    pub id: i64,
    pub season_number: i32,
    #[serde(default, deserialize_with = "lossy")]
    pub episodes: Vec<Episode>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Episode {
    pub id: i64,
    pub episode_number: i32,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub runtime: Option<i32>,
    pub still_url: Option<String>,
    #[serde(default)]
    pub has_file: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
    pub episode_id: Option<i64>,
    #[serde(default)]
    pub position_seconds: f64,
    #[serde(default)]
    pub duration_seconds: f64,
}

/// A title as the likes and the history list it, or one of their episodes or seasons.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub media_id: i64,
    #[serde(alias = "mediaTitle")]
    pub title: String,
    #[serde(default)]
    pub media_type: Kind,
    pub poster_url: Option<String>,
    pub fanart_url: Option<String>,
    pub season_id: Option<i64>,
    pub episode_id: Option<i64>,
}

impl From<Listed> for Media {
    fn from(l: Listed) -> Self {
        Self { id: l.media_id, title: l.title, kind: l.media_type, poster_url: l.poster_url, fanart_url: l.fanart_url, ..Self::default() }
    }
}

/// A row that carries its title: a collection's entry, a person's credit, a playlist's item.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub media: Media,
    pub job: Option<String>,
    /// A playlist's item says it here, not on its title.
    #[serde(default)]
    pub watched: bool,
    #[serde(default)]
    pub progress_percent: f32,
    /// A playlist's own number for this row, and its episode when it is one.
    #[serde(default)]
    pub item_id: i64,
    pub episode: Option<ListedEpisode>,
}

#[derive(Debug, Deserialize)]
pub struct ListedEpisode {
    #[serde(flatten)]
    pub episode: Episode,
    pub season: Option<SeasonNumber>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonNumber {
    pub season_number: i32,
}

#[derive(Debug, Deserialize)]
pub struct Collection {
    #[serde(default, deserialize_with = "lossy")]
    pub entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
pub struct Filmography {
    #[serde(default, deserialize_with = "lossy")]
    pub cast: Vec<Entry>,
    #[serde(default, deserialize_with = "lossy")]
    pub crew: Vec<Entry>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Likes {
    #[serde(default)]
    pub media: bool,
    /// The episodes, or the songs of an album.
    #[serde(default, rename = "episodeIds")]
    pub items: Vec<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_fields_and_kinds_are_accepted_and_bad_rows_dropped() {
        let json = r#"{"total": 4, "next": {}, "data": [
            {"id": 1, "title": "Film A", "type": "movie", "surprise": [1], "rating": 7.3, "genres": ["Drama", 3]},
            {"id": 2, "title": "Something", "type": "hologram"},
            {"title": "no id"},
            {"id": 3, "title": "Show", "type": "series", "seasons": [{"seasonNumber": 1, "episodes": [{"id": 9, "episodeNumber": 1}, {}]}, null]}
        ]}"#;
        let page: Page<Media> = serde_json::from_str(json).unwrap();
        assert_eq!(page.total, 4);
        assert_eq!(page.data.iter().map(|m| m.kind).collect::<Vec<_>>(), [Kind::Movie, Kind::Other, Kind::Series]);
        assert_eq!(page.data[0].genres, ["Drama"]);
        assert_eq!(page.data[2].seasons[0].episodes.len(), 1);
    }

    #[test]
    fn tags_come_from_the_first_file() {
        let media = |streams: &str| -> Media {
            serde_json::from_str(&format!(r#"{{"id": 1, "title": "Film A", "files": [{{"streamInfo": {streams}}}]}}"#)).unwrap()
        };
        let wide = r#"{"video": [{"width": 3840, "height": 1600, "hdrFormat": "HDR10", "dvProfile": 8}], "audio": [{"channels": 2}, {"channels": 8}]}"#;
        assert_eq!(media(wide).tags(), ["4K", "Dolby Vision", "7.1"]);
        assert_eq!(
            media(r#"{"video": [{"width": 1440, "height": 1080, "hdrFormat": null}], "audio": [{"channels": 6}]}"#).tags(),
            ["1080p", "5.1"]
        );
        assert!(media(r#"{"video": [{"width": 720, "height": 576}]}"#).tags().is_empty() && media("null").tags().is_empty());
    }
}
