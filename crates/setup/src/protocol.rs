//! The messages of `PROTOCOL.md`.

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

pub const VERSION: u8 = 1;
pub const SERVICE_UUID: &str = "b244fda5-077d-4891-8053-845fdc50dd11";
pub const COMMAND_UUID: &str = "b39a7a36-c6f0-4bed-9dac-ff650a0d7005";
pub const STATE_UUID: &str = "2db70bf7-23d1-4c96-9c49-f9f416c49bd3";
/// The largest value GATT carries.
pub const MAX_VALUE: usize = 512;

/// No `Debug`: it holds the Wi-Fi password.
#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    Setup {
        #[serde(default)]
        server: String,
        /// This box is to be the server: `server` is left out.
        #[serde(default)]
        host: bool,
        lang: String,
        name: String,
        wifi: Option<Join>,
    },
    Scan,
}

#[derive(Deserialize)]
pub struct Join {
    pub ssid: String,
    pub password: Option<String>,
    #[serde(default)]
    pub hidden: bool,
}

/// A written value: a command, or one of a version or kind this box does not know.
pub struct Request {
    pub id: u32,
    pub command: Option<Command>,
}

/// `None` while the JSON is incomplete or has no `id`.
pub fn parse(bytes: &[u8]) -> Option<Request> {
    #[derive(Deserialize)]
    struct Header {
        v: u8,
        id: u32,
    }
    let header: Header = serde_json::from_slice(bytes).ok()?;
    let command = (header.v == VERSION).then(|| serde_json::from_slice(bytes).ok()).flatten();
    Some(Request { id: header.id, command })
}

pub fn is_complete(bytes: &[u8]) -> bool {
    serde_json::from_slice::<IgnoredAny>(bytes).is_ok()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    Ready,
    Joining,
    /// The box brings its own server, then starts it.
    Downloading,
    Starting,
    Checking,
    Approve,
    Done,
}

/// What can go wrong. The last four are only for the TV.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    WrongPassword,
    NetworkNotFound,
    NoAddress,
    JoinFailed,
    ServerUnreachable,
    CodeExpired,
    Version,
    NoSpace,
    DownloadFailed,
    StartFailed,
    PhoneLost,
    TooManyCodes,
    TimedOut,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Net {
    pub ssid: String,
    pub signal: u8,
    pub secure: bool,
}

/// No `Debug`: it holds the quick-connect code.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub v: u8,
    pub id: u32,
    pub step: Stage,
    pub check: String,
    pub ethernet: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wifi: Option<String>,
    pub nets: Vec<Net>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Fault>,
    /// This box can be the server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<u8>,
    /// Where the box's own server is for the phone, and what its first account asks for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
}

impl State {
    /// The value to read: the weakest networks are dropped until it fits.
    pub fn encode(&self) -> Vec<u8> {
        let mut state = self.clone();
        loop {
            let bytes = serde_json::to_vec(&state).expect("plain data");
            if bytes.len() <= MAX_VALUE || state.nets.pop().is_none() {
                return bytes;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn examples() -> Value {
        serde_json::from_str(include_str!("../tests/messages.json")).unwrap()
    }

    #[test]
    fn every_example_command_is_understood() {
        let examples = examples();
        assert_eq!(examples["version"], VERSION);
        assert_eq!(
            [&examples["uuids"]["service"], &examples["uuids"]["command"], &examples["uuids"]["state"]],
            [SERVICE_UUID, COMMAND_UUID, STATE_UUID]
        );
        for example in examples["commands"].as_array().unwrap() {
            let request = parse(example.to_string().as_bytes()).unwrap();
            assert_eq!(request.id, example["id"]);
            assert!(request.command.is_some(), "{}", example["cmd"]);
        }
    }

    #[test]
    fn every_example_state_is_what_the_box_writes() {
        for example in examples()["states"].as_array().unwrap() {
            let state: State = serde_json::from_value(example.clone()).unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&state.encode()).unwrap(), *example);
        }
    }

    #[test]
    fn a_long_network_list_is_cut_to_fit() {
        let nets = (0..40).map(|i| Net { ssid: format!("network {i}"), signal: 100 - i, secure: true }).collect();
        let bytes = State { nets, ..State::default() }.encode();
        assert!(bytes.len() <= MAX_VALUE);
        let state: State = serde_json::from_slice(&bytes).unwrap();
        assert!(!state.nets.is_empty() && state.nets[0].signal == 100);
    }

    #[test]
    fn half_a_value_and_another_version_are_told_apart() {
        assert!(parse(br#"{"v":1,"id":2,"cmd":"sc"#).is_none());
        for other in [br#"{"v":2,"id":3,"cmd":"scan"}"#.as_slice(), br#"{"v":1,"id":3,"cmd":"dance"}"#] {
            let request = parse(other).unwrap();
            assert!(request.id == 3 && request.command.is_none());
        }
    }
}
