//! What a server is told about this box: its state, and a problem report sent on a press.

use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;

use crate::api::{Client, Error, Result};

const EVERY: Duration = Duration::from_secs(300);
/// Within the 64 KB a server takes, once written as JSON.
const REPORT: usize = 48_000;

/// The contract's fields, and no other; `None` is left out.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_full: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_battery: Option<u8>,
}

impl Client {
    /// False once this sign-in's server answered that it knows nothing of boxes.
    pub fn takes_reports(&self) -> bool {
        self.signed_in() && self.refused() != Some(self.turn())
    }

    fn tell(&self, method: &str, path: &str, body: &serde_json::Value) -> Result<()> {
        let turn = self.turn();
        match self.exchange(turn, method, path, Some(body))?.0 {
            200..300 => Ok(()),
            status => {
                if status == 404 {
                    self.refuse(turn);
                }
                Err(Error::Status(status))
            }
        }
    }

    /// The start of a long report and, above all, its end.
    pub fn send_report(&self, text: &str) -> Result<()> {
        self.tell("POST", "/api/devices/reports", &json!({"text": fitted(text)}))
    }
}

/// The report as the server takes it: too long, its middle goes.
pub fn fitted(text: &str) -> String {
    if text.len() <= REPORT {
        return text.into();
    }
    let head = text.floor_char_boundary(2_000);
    let tail = text.ceil_char_boundary(text.len() - (REPORT - head - 10));
    format!("{}\n…\n{}", &text[..head], &text[tail..])
}

/// Sends the state after each registration, then when it changes.
pub struct Reporter<F> {
    read: F,
    read_at: Option<Instant>,
    now: BoxState,
    sent: Option<BoxState>,
}

impl<F: Fn() -> BoxState> Reporter<F> {
    pub fn new(read: F) -> Self {
        Self { read, read_at: None, now: BoxState::default(), sent: None }
    }

    pub fn turn(&mut self, client: &Client, registered: bool) {
        if !client.takes_reports() {
            return;
        }
        if registered {
            self.sent = None;
        }
        if registered || self.read_at.is_none_or(|at| at.elapsed() >= EVERY) {
            (self.now, self.read_at) = ((self.read)(), Some(Instant::now()));
        }
        if self.sent.as_ref() == Some(&self.now) {
            return;
        }
        let body = serde_json::to_value(&self.now).unwrap_or_default();
        // Only a lost network is tried again at once.
        if !matches!(client.tell("PUT", "/api/devices/boxes/health", &body), Err(Error::Offline(_))) {
            self.sent = Some(self.now.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::api::tests::{cleanup, client, serve};

    #[test]
    fn the_state_holds_only_the_contract_and_an_older_server_is_left_alone() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (seen, old) = (calls.clone(), Arc::new(Mutex::new(false)));
        let gone = old.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            if *gone.lock().unwrap() { (404, r#"{"statusCode":404}"#.into()) } else { (204, String::new()) }
        });
        let client = client("boxes", &base, Some(("a", "r")));
        let power = Cell::new(false);
        let mut reporter = Reporter::new(|| BoxState { update: Some("ok"), power: Some(power.get()), ..BoxState::default() });
        reporter.turn(&client, true);
        reporter.turn(&client, false);
        assert_eq!(calls.lock().unwrap().as_slice(), [r#"PUT /api/devices/boxes/health {"power":false,"update":"ok"}"#]);
        power.set(true);
        reporter.turn(&client, true);
        assert_eq!(calls.lock().unwrap().len(), 2);

        *old.lock().unwrap() = true;
        assert!(matches!(client.send_report("text"), Err(Error::Status(404))));
        assert!(!client.takes_reports());
        reporter.turn(&client, true);
        assert_eq!(calls.lock().unwrap().len(), 3);
        cleanup(&client);
    }

    #[test]
    fn a_long_report_keeps_its_end() {
        let sent = Arc::new(Mutex::new(String::new()));
        let seen = sent.clone();
        let base = serve(move |_, _, body| {
            *seen.lock().unwrap() = body.into();
            (201, "{}".into())
        });
        let client = client("report", &base, Some(("a", "r")));
        client.send_report(&format!("Box\n{}the end", "é line\n".repeat(20_000))).unwrap();
        let body = sent.lock().unwrap().clone();
        assert!(body.len() < 65_536 && body.contains("Box") && body.contains("the end"), "{}", body.len());
        cleanup(&client);
    }
}
