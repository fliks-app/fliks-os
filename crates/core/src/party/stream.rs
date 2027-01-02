//! The event stream of the party this device is in: server-sent events, over one long request.

use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{Anchor, Item, Member, Message, Proposal, State};
use crate::api::{Client, encode};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub enum Event {
    #[serde(rename = "sse.connected")]
    Connected {},
    #[serde(rename = "party.state")]
    State { party_id: i64, rev: u64, state: State, item: Option<Item>, anchor: Anchor, when_ms: Option<f64> },
    #[serde(rename = "party.programme")]
    Programme { party_id: i64, rev: u64, item: Option<Item> },
    #[serde(rename = "party.members")]
    Members { party_id: i64, rev: u64, members: Vec<Member> },
    #[serde(rename = "party.proposals")]
    Proposals { party_id: i64, proposals: Vec<Proposal> },
    #[serde(rename = "party.settings")]
    Settings {
        party_id: i64,
        rev: u64,
        name: String,
        policy: String,
        reactions_enabled: bool,
        chat_enabled: bool,
        rotation: bool,
        public: bool,
    },
    #[serde(rename = "party.message")]
    Message { party_id: i64, message: Message },
    #[serde(rename = "party.reaction")]
    Reaction { party_id: i64, user_id: i64, username: String, emoji: String },
    /// `reason`: `host_ended`, `expired` or `kicked`.
    #[serde(rename = "party.closed")]
    Closed { party_id: i64, reason: String, by: Option<String> },
    #[serde(rename = "party.starting")]
    Starting { party_id: i64 },
    #[serde(rename = "party.updated")]
    Updated { party_id: i64 },
}

/// One line of the stream; the event it completes, if it is one of ours.
fn line(data: &mut String, line: &str) -> Option<Event> {
    if let Some(more) = line.strip_prefix("data:") {
        data.push_str(more.strip_prefix(' ').unwrap_or(more));
        return None;
    }
    if !line.is_empty() {
        return None;
    }
    serde_json::from_str(&std::mem::take(data)).ok()
}

// One at a time, moved once: boxing would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq)]
pub enum Signal {
    /// The connection is up: the party may be joined on it.
    Up,
    Event(Event),
    Down,
}

/// The server pings every 30 s.
const SILENT: Duration = Duration::from_secs(75);
const CHECK: Duration = Duration::from_millis(250);

fn open(client: &Arc<Client>, device: &str, name: &str, language: &str) -> Option<Receiver<String>> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Ticket {
        ticket: String,
    }
    let ticket: Ticket = client.post("/api/system/events/ticket", &serde_json::json!({})).ok()?;
    let path = format!(
        "/api/system/events?ticket={}&ff=tv&name={}&lang={}&device={}",
        encode(&ticket.ticket),
        encode(name),
        encode(language),
        encode(device),
    );
    let body = client.stream(&path).ok()?;
    let (out, lines) = channel();
    // Left behind when the receiver goes: it ends on the next ping.
    std::thread::spawn(move || {
        for line in BufReader::new(body).lines().map_while(Result::ok) {
            if out.send(line).is_err() {
                break;
            }
        }
    });
    Some(lines)
}

/// Blocks, reconnecting, until `on` is cleared or the account changes.
pub fn listen(client: &Arc<Client>, device: &str, name: &str, language: &str, on: &AtomicBool, each: impl Fn(Signal)) {
    let turn = client.turn();
    let going = || on.load(Ordering::Relaxed) && client.turn() == turn && client.signed_in();
    let mut wait = Duration::from_secs(1);
    while going() {
        if let Some(lines) = open(client, device, name, language) {
            let (mut data, mut heard) = (String::new(), Instant::now());
            while going() {
                match lines.recv_timeout(CHECK) {
                    Ok(text) => {
                        heard = Instant::now();
                        match line(&mut data, &text) {
                            Some(Event::Connected {}) => {
                                wait = Duration::from_secs(1);
                                each(Signal::Up);
                            }
                            Some(event) => each(Signal::Event(event)),
                            None => {}
                        }
                    }
                    Err(RecvTimeoutError::Timeout) if heard.elapsed() < SILENT => {}
                    Err(_) => break,
                }
            }
        }
        if !going() {
            return;
        }
        each(Signal::Down);
        let since = Instant::now();
        while going() && since.elapsed() < wait {
            std::thread::sleep(CHECK);
        }
        wait = (wait * 2).min(Duration::from_secs(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fed(text: &str) -> Vec<Event> {
        let mut data = String::new();
        text.split('\n').filter_map(|l| line(&mut data, l)).collect()
    }

    #[test]
    fn events_are_read_and_the_rest_skipped() {
        let events = fed(concat!(
            "data: {\"type\":\"sse.connected\",\"connectionId\":\"c\"}\n\n",
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "data: {\"type\":\"library.updated\"}\n\n",
            ": comment\n\n",
            "id: 4\ndata: {\"type\":\"party.state\",\"partyId\":3,\"rev\":8,\"state\":\"waiting\",",
            "\"item\":{\"mediaId\":9},\"anchor\":{\"position\":4,\"serverTimeMs\":10},\"whenMs\":null,\"by\":null,\"action\":\"seek\"}\n\n",
            "data: {\"type\":\"party.closed\",\"partyId\":3,\"reason\":\"kicked\",\"by\":\"a\"}\n\n",
        ));
        assert_eq!(events.len(), 3, "{events:?}");
        assert_eq!(events[0], Event::Connected {});
        assert!(matches!(&events[1], Event::State { rev: 8, state: State::Waiting, when_ms: None, item: Some(i), .. } if i.media_id == 9));
        assert_eq!(events[2], Event::Closed { party_id: 3, reason: "kicked".into(), by: Some("a".into()) });
    }
}
