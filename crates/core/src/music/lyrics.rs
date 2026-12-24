//! The words of a track, followed line by line when the server knows their times.

use serde::Deserialize;

use crate::api::{Client, Result};
use crate::models::lossy;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    pub lines: Vec<String>,
    /// Second at which each line is sung; empty when the words have no times.
    starts: Vec<f64>,
}

impl Lyrics {
    pub fn timed(&self) -> bool {
        !self.starts.is_empty()
    }

    /// The line being sung; `None` before the first.
    pub fn line(&self, seconds: f64) -> Option<usize> {
        self.starts.iter().rposition(|start| *start <= seconds)
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Answer {
    #[serde(deserialize_with = "lossy")]
    structured_lyrics: Vec<Sheet>,
}

/// Times in milliseconds.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Sheet {
    kind: String,
    synced: bool,
    offset: f64,
    #[serde(deserialize_with = "lossy")]
    line: Vec<Line>,
}

#[derive(Deserialize)]
struct Line {
    start: Option<f64>,
    value: String,
}

/// `None` when the server has no words for the track.
pub fn of(client: &Client, item: i64) -> Result<Option<Lyrics>> {
    client.get(&format!("/api/items/{item}/lyrics")).map(|a: Option<Answer>| read(a.unwrap_or_default()))
}

fn read(answer: Answer) -> Option<Lyrics> {
    let mut sheets = answer.structured_lyrics;
    let main = sheets.iter().position(|s| s.kind == "main").unwrap_or(0);
    let sheet = (main < sheets.len()).then(|| sheets.swap_remove(main)).filter(|s| !s.line.is_empty())?;
    // A positive offset shows the words sooner.
    let start = |l: &Line| l.start.map(|ms| (ms - sheet.offset) / 1000.0);
    let starts: Option<Vec<f64>> = sheet.line.iter().map(start).collect();
    let starts = starts.filter(|_| sheet.synced).unwrap_or_default();
    Some(Lyrics { lines: sheet.line.into_iter().map(|l| l.value).collect(), starts })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lyrics(json: &str) -> Option<Lyrics> {
        read(serde_json::from_str(json).unwrap())
    }

    #[test]
    fn the_line_follows_the_time_and_the_offset() {
        let l = lyrics(
            r#"{"structuredLyrics":[{"kind":"translation","line":[{"value":"no"}]},
            {"kind":"main","synced":true,"offset":500,"line":[{"start":1000,"value":"one"},{"start":3000,"value":"two"}]}]}"#,
        );
        let l = l.unwrap();
        assert!(l.timed());
        assert_eq!([0.4, 0.5, 2.4, 2.5, 99.0].map(|t| l.line(t)), [None, Some(0), Some(0), Some(1), Some(1)]);
    }

    #[test]
    fn words_without_times_are_only_shown() {
        let plain = r#"{"structuredLyrics":[{"kind":"main","synced":true,"line":[{"start":1,"value":"a"},{"value":"b"}]}]}"#;
        let l = lyrics(plain).unwrap();
        assert_eq!((l.timed(), l.line(50.0), l.lines.len()), (false, None, 2));
        assert_eq!(lyrics(r#"{"structuredLyrics":[]}"#), None);
        assert_eq!(lyrics(r#"{"structuredLyrics":[{"line":[]}],"instrumental":true}"#), None);
    }
}
