//! The words of a song with the second each is sung, and the notes of its melody.

use std::ops::Range;

use serde::Deserialize;

use crate::api::{Client, Result};
use crate::models::lossy;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    /// A space comes before it: syllables of one word have none.
    pub gap: bool,
    start: f64,
    end: f64,
}

impl Word {
    /// How much of it is sung, from 0 to 1.
    pub fn sung(&self, seconds: f64) -> f32 {
        if self.end <= self.start {
            return f32::from(u8::from(seconds >= self.start));
        }
        ((seconds - self.start) / (self.end - self.start)).clamp(0.0, 1.0) as f32
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub words: Vec<Word>,
    start: f64,
    /// The side of a duet: 0 for a song of one voice, else 1 or 2.
    pub side: u8,
}

impl Line {
    /// Its words cut to rows of `across` letters; syllables of one word stay together.
    pub fn rows(&self, across: usize) -> Vec<Range<usize>> {
        let words = &self.words;
        let (mut rows, mut start, mut length, mut at) = (Vec::new(), 0, 0, 0);
        while at < words.len() {
            let end = (at + 1..words.len()).find(|&i| words[i].gap).unwrap_or(words.len());
            let word = words[at..end].iter().map(|w| w.text.chars().count()).sum::<usize>() + 1;
            if length + word > across && at > start {
                rows.push(start..at);
                (start, length) = (at, 0);
            }
            (length, at) = (length + word, end);
        }
        rows.push(start..words.len());
        rows
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    pub start: f64,
    pub end: f64,
    /// The pitch within its octave, from 0 to 12.
    pub fold: f32,
    pub golden: bool,
    pub side: u8,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub lines: Vec<Line>,
    /// In the order of their starts; empty without a reference melody.
    pub notes: Vec<Note>,
}

impl Words {
    /// The line being sung: the last one started; `None` before the first.
    pub fn line(&self, seconds: f64) -> Option<usize> {
        self.lines.iter().rposition(|l| l.start <= seconds)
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
#[serde(rename_all = "camelCase", default)]
struct Sheet {
    kind: String,
    synced: bool,
    offset: f64,
    #[serde(deserialize_with = "lossy")]
    line: Vec<Text>,
    #[serde(deserialize_with = "lossy")]
    agents: Vec<Agent>,
    #[serde(deserialize_with = "lossy")]
    cue_line: Vec<Cues>,
}

#[derive(Deserialize)]
struct Text {
    start: Option<f64>,
    value: String,
}

#[derive(Deserialize)]
struct Agent {
    id: String,
    role: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cues {
    index: usize,
    agent_id: Option<String>,
    #[serde(default, deserialize_with = "lossy")]
    cue: Vec<Cue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cue {
    start: Option<f64>,
    end: Option<f64>,
    byte_end: usize,
    pitch: Option<f64>,
    #[serde(default)]
    golden: bool,
}

/// `None` when the server has no timed words for the track.
pub fn of(client: &Client, item: i64) -> Result<Option<Words>> {
    let path = format!("/api/items/{item}/lyrics?enhanced=true");
    client.get(&path).map(|a: Option<Answer>| read(a.unwrap_or_default()))
}

fn read(answer: Answer) -> Option<Words> {
    let mut sheets = answer.structured_lyrics;
    let main = sheets.iter().position(|s| s.kind == "main").unwrap_or(0);
    let sheet = (main < sheets.len()).then(|| sheets.swap_remove(main)).filter(|s| s.synced)?;
    // A positive offset shows the words sooner.
    let second = |ms: f64| (ms - sheet.offset) / 1000.0;
    // A background or a group voice never takes a side.
    let sides: Vec<&str> = sheet.agents.iter().filter(|a| a.role == "main" || a.role == "voice").map(|a| a.id.as_str()).collect();
    let side = |agent: Option<&str>| match agent.and_then(|id| sides.iter().position(|&s| s == id)) {
        Some(at) if sides.len() > 1 => 1 + (at % 2) as u8,
        _ => 0,
    };
    let mut words = Words::default();
    for (index, text) in sheet.line.iter().enumerate() {
        let cues = sheet.cue_line.iter().find(|c| c.index == index);
        let side = side(cues.and_then(|c| c.agent_id.as_deref()));
        let start = text.start.map(second);
        let (mut line, mut from, mut space) = (Vec::new(), 0, false);
        for cue in cues.into_iter().flat_map(|c| &c.cue) {
            let Some(part) = text.value.get(from..cue.byte_end) else { continue };
            let Some(at) = cue.start.map(second).or(start) else { continue };
            let end = cue.end.map_or(at, second);
            if let Some(pitch) = cue.pitch {
                words.notes.push(Note { start: at, end, fold: pitch.rem_euclid(12.0) as f32, golden: cue.golden, side });
            }
            let gap = space || part.starts_with(char::is_whitespace);
            (from, space) = (cue.byte_end.max(from), part.ends_with(char::is_whitespace));
            let part = part.trim();
            if !part.is_empty() {
                line.push(Word { text: part.into(), gap: gap && !line.is_empty(), start: at, end });
            }
        }
        // What no cue covers goes with the last word.
        match (line.last_mut(), text.value.get(from..).map(str::trim_end).filter(|rest| !rest.is_empty())) {
            (Some(last), Some(rest)) => last.text += rest,
            (None, _) if !text.value.trim().is_empty() => {
                let at = start?;
                line.push(Word { text: text.value.trim().into(), gap: false, start: at, end: at });
            }
            _ => {}
        }
        let Some(start) = start.or_else(|| line.first().map(|w| w.start)) else { continue };
        words.lines.push(Line { words: line, start, side });
    }
    words.notes.sort_by(|a, b| a.start.total_cmp(&b.start));
    (!words.lines.is_empty()).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(json: &str) -> Option<Words> {
        read(serde_json::from_str(json).unwrap())
    }

    fn texts(line: &Line) -> Vec<(&str, bool)> {
        line.words.iter().map(|w| (w.text.as_str(), w.gap)).collect()
    }

    #[test]
    fn each_word_fills_in_its_time() {
        let w = words(
            r#"{"structuredLyrics":[{"kind":"main","synced":true,"offset":500,
            "line":[{"start":1500,"value":"Hap py day!"},{"start":5000,"value":"again"}],
            "cueLine":[{"index":0,"cue":[{"start":1500,"end":2500,"byteStart":0,"byteEnd":3,"pitch":62},
              {"start":2500,"end":3000,"byteStart":4,"byteEnd":6},{"start":3000,"end":3500,"byteStart":7,"byteEnd":10,"golden":true}]}]}]}"#,
        )
        .unwrap();
        assert_eq!(texts(&w.lines[0]), [("Hap", false), ("py", true), ("day!", true)]);
        let first = &w.lines[0].words[0];
        assert_eq!([0.5, 1.0, 1.5, 2.0, 9.0].map(|t| first.sung(t)), [0.0, 0.0, 0.5, 1.0, 1.0]);
        assert_eq!([0.9, 1.0, 4.4, 4.5].map(|t| w.line(t)), [None, Some(0), Some(0), Some(1)]);
        assert_eq!(w.notes, [Note { start: 1.0, end: 2.0, fold: 2.0, golden: false, side: 0 }]);
        // A line with no cue lights up at once.
        assert_eq!([4.4, 4.5].map(|t| w.lines[1].words[0].sung(t)), [0.0, 1.0]);
    }

    #[test]
    fn syllables_stay_together_and_a_duet_takes_sides() {
        let w = words(
            r#"{"structuredLyrics":[{"kind":"main","synced":true,
            "agents":[{"id":"a","role":"main"},{"id":"b","role":"voice"},{"id":"c","role":"bg"}],
            "line":[{"start":0,"value":"sing on"},{"start":2000,"value":"é é"}],
            "cueLine":[{"index":0,"agentId":"a","cue":[{"start":0,"end":1,"byteStart":0,"byteEnd":2},
              {"start":1,"end":2,"byteStart":2,"byteEnd":5},{"start":2,"end":3,"byteStart":5,"byteEnd":7}]},
              {"index":1,"agentId":"b","cue":[{"start":2000,"end":2100,"byteStart":0,"byteEnd":2}]}]}]}"#,
        )
        .unwrap();
        assert_eq!(texts(&w.lines[0]), [("si", false), ("ng", false), ("on", true)]);
        assert_eq!(texts(&w.lines[1]), [("é é", false)]);
        assert_eq!(w.lines.iter().map(|l| l.side).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn a_long_line_goes_on_underneath_between_words() {
        let line = Line {
            words: [("one", false), ("two", true), ("thr", true), ("ee", false), ("four", true)]
                .map(|(text, gap)| Word { text: text.into(), gap, start: 0.0, end: 0.0 })
                .into(),
            start: 0.0,
            side: 0,
        };
        assert_eq!(line.rows(40).len(), 1);
        assert_eq!(line.rows(10), [0..2, 2..4, 4..5], "the two syllables stay together");
        assert_eq!(line.rows(2), [0..1, 1..2, 2..4, 4..5], "a word longer than a row has its own");
    }

    #[test]
    fn words_without_times_are_not_sung() {
        assert_eq!(words(r#"{"structuredLyrics":[{"kind":"main","synced":false,"line":[{"value":"a"}]}]}"#), None);
        assert_eq!(words(r#"{"structuredLyrics":[]}"#), None);
    }
}
