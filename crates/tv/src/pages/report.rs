//! "Report a problem" on a title, for the pages and for the player.

use fliks_core::api::{Client, Error, Result};
use serde_json::{Value, json};

use super::{ChoicePage, Cmd, Cx, Page};
use crate::sheet::row;
use crate::{Message, Row, Title};

/// The server's kinds, in the order of the rows.
pub const REASONS: [(&str, Title); 5] = [
    ("video", Title::ProblemPicture),
    ("audio", Title::ProblemSound),
    ("subtitles", Title::ProblemSubtitles),
    ("playback", Title::ProblemPlayback),
    ("other", Title::ProblemOther),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub media: i64,
    /// The episode.
    pub item: Option<i64>,
    /// The version that played, when it is known.
    pub file: Option<i64>,
}

/// Fails on a server without problem reports, or one that refuses them.
pub fn offered(c: &Client) -> Result<()> {
    c.get::<Value>("/api/problems?limit=1").map(|_| ())
}

/// The sheet of reasons; `name` says what is reported.
pub fn open(cx: &mut Cx, name: String) {
    let rows = REASONS.iter().map(|&(_, title)| Row { title, ..row() }).collect();
    cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::Problem, rows).with_subtitle(name))));
}

impl Report {
    /// The request for the reason on row `index`.
    pub fn request(&self, index: usize) -> Option<(String, Value)> {
        let mut body = json!({"kind": REASONS.get(index)?.0});
        if let Some(item) = self.item {
            body["itemId"] = item.into();
        }
        if let Some(file) = self.file {
            body["mediaFileId"] = file.into();
        }
        Some((format!("/api/media/{}/problems", self.media), body))
    }
}

/// What the answer says to the person.
pub fn outcome(answer: Result<()>) -> Cmd {
    match answer {
        Ok(()) => Cmd::Toast(Message::Reported),
        Err(Error::Status(409)) => Cmd::Toast(Message::AlreadyReported),
        Err(Error::SignedOut) => Cmd::SignIn,
        Err(_) => Cmd::ActionFailed,
    }
}

/// Sends the reason picked on the sheet.
pub fn send<P: Page>(cx: &Cx, report: &Report, index: usize) {
    if let Some((path, body)) = report.request(index) {
        cx.change("POST", path, body, |_: &mut P, cx, answer| cx.cmds.push(outcome(answer)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_names_its_reason_and_only_what_is_known() {
        let report = Report { media: 3, item: Some(9), file: None };
        let (path, body) = report.request(1).unwrap();
        assert_eq!((path.as_str(), body), ("/api/media/3/problems", json!({"kind": "audio", "itemId": 9})));
        assert!(report.request(5).is_none());
    }
}
