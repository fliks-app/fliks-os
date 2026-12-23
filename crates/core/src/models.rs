//! Only the fields the screens read. Unknown fields are ignored, unknown kinds have a case.

use serde::{Deserialize, Deserializer};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Series,
    #[default]
    #[serde(other)]
    Other,
}

impl Kind {
    pub fn supported(self) -> bool {
        self != Kind::Other
    }
}

/// A row that cannot be read is dropped, the others survive.
fn lossy<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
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
    pub episode_label: Option<String>,
    pub fanart_url: Option<String>,
    pub still_url: Option<String>,
    #[serde(default)]
    pub position_seconds: f64,
    #[serde(default)]
    pub duration_seconds: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub id: i64,
    pub name: String,
    #[serde(default, deserialize_with = "lossy")]
    pub media_types: Vec<Kind>,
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
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Season {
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

#[derive(Debug, Default, Deserialize)]
pub struct Likes {
    #[serde(default)]
    pub media: bool,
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
}
