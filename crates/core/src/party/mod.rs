//! Watch parties, as `server/docs/spec/watch-party.md` has them: what the server says and is asked.

pub mod clock;
pub mod drive;
pub mod room;
pub mod stream;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{Client, Error, Result};
use crate::models::{List, lossy};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    pub media_id: i64,
    pub media_file_id: Option<i64>,
    pub episode_id: Option<i64>,
    pub item_id: Option<i64>,
    pub title: String,
    pub poster_url: Option<String>,
    pub fanart_url: Option<String>,
    /// `album` marks a track, the music player's.
    pub media_type: String,
    /// This account cannot open it: no title, no picture.
    pub hidden: bool,
    pub added_by: Option<i64>,
}

impl Item {
    pub fn track(&self) -> bool {
        self.media_type == "album"
    }

    /// The same row of a programme, whatever the server says of it this time.
    pub fn same(&self, other: &Self) -> bool {
        (self.media_id, self.episode_id, self.item_id) == (other.media_id, other.episode_id, other.item_id)
    }

    /// As a body names it.
    pub fn named(&self) -> Value {
        let mut named = serde_json::json!({"mediaId": self.media_id});
        for (key, id) in [("mediaFileId", self.media_file_id), ("episodeId", self.episode_id), ("itemId", self.item_id)] {
            if let Some(id) = id {
                named[key] = id.into();
            }
        }
        named
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Person {
    pub user_id: i64,
    pub username: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Member {
    pub user_id: i64,
    pub username: String,
    pub device_id: String,
    /// `host` or `member`.
    pub role: String,
    /// `ready`, `buffering`, `away` or `waiting`.
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct System {
    pub kind: String,
    pub by: Option<String>,
    pub args: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Message {
    pub id: u64,
    pub user_id: Option<i64>,
    pub username: Option<String>,
    pub text: String,
    pub system: Option<System>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Proposal {
    pub id: i64,
    pub item: Item,
    pub proposed_by: i64,
    pub upvoter_ids: Vec<i64>,
    pub downvoter_ids: Vec<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Anchor {
    /// Seconds in the film.
    pub position: f64,
    pub server_time_ms: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Paused,
    Playing,
    /// Nothing runs, and any state this version does not know.
    #[default]
    #[serde(other)]
    Idle,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Playback {
    pub state: State,
    pub anchor: Anchor,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub rev: u64,
    pub playback: Option<Playback>,
    #[serde(deserialize_with = "lossy")]
    pub members: Vec<Member>,
    #[serde(deserialize_with = "lossy")]
    pub messages: Vec<Message>,
}

/// A party as listed, and with the rest when one was asked.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Party {
    pub id: i64,
    pub name: String,
    /// `scheduled`, `live` or `ended`.
    pub status: String,
    pub scheduled_at: Option<String>,
    pub host: Person,
    pub item: Option<Item>,
    pub member_count: usize,
    pub public: bool,
    /// `everyone` or `host_only`.
    pub policy: String,
    pub reactions_enabled: bool,
    pub chat_enabled: bool,
    pub rotation: bool,
    #[serde(deserialize_with = "lossy")]
    pub guests: Vec<Person>,
    #[serde(deserialize_with = "lossy")]
    pub proposals: Vec<Proposal>,
    pub live: Option<Snapshot>,
}

impl Party {
    pub fn live(&self) -> bool {
        self.status == "live"
    }
}

/// The emojis the server has a picture of, and those offered first.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Reactions {
    pub animations: std::collections::HashMap<String, String>,
    pub defaults: Vec<String>,
}

/// Why something was not done: the server's key, or nothing when it did not answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub key: String,
    /// Who cannot open what was asked.
    pub names: Vec<String>,
}

fn refusal(status: u16, body: &Value) -> Refusal {
    let names = body["usernames"].as_array().into_iter().flatten().filter_map(Value::as_str).map(Into::into).collect();
    let mut key: String = body["message"].as_str().unwrap_or_default().into();
    // A stale change is answered with the bare party, the only 409 without a key.
    if status == 409 && key.is_empty() {
        key = "party.error_stale".into();
    }
    Refusal { status, key, names }
}

impl Refusal {
    /// The party will not have this device; any other failed join is worth asking again.
    pub fn ends_the_join(&self) -> bool {
        matches!(self.status, 403 | 404 | 409) && self.key != "party.error_no_connection"
    }
}

/// A change, made as the account of `turn`; the answer is `Null` when it has no body.
pub fn send(client: &Client, turn: u64, method: &str, path: &str, body: Option<&Value>) -> std::result::Result<Value, Refusal> {
    let (status, bytes) = client.exchange(turn, method, path, body).map_err(|_| Refusal::default())?;
    let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if (200..300).contains(&status) { Ok(answer) } else { Err(refusal(status, &answer)) }
}

/// This box as a party member, apart from what it is to the remote.
pub fn device(client: &Client) -> String {
    format!("{}#party", client.device_id())
}

/// A change to party `id`: `tail` follows its address.
pub fn change(client: &Client, turn: u64, id: i64, method: &str, tail: &str, body: Option<&Value>) -> std::result::Result<Value, Refusal> {
    send(client, turn, method, &format!("/api/parties/{id}{tail}"), body)
}

fn read<T: DeserializeOwned>(client: &Client, path: &str) -> Result<T> {
    client.get(path)
}

/// `None` on a server without watch parties, or one that refuses them to this account.
pub fn list(client: &Client) -> Result<Option<Vec<Party>>> {
    match read::<List<Party>>(client, "/api/parties") {
        Ok(list) => Ok(Some(list.0)),
        Err(Error::Status(403 | 404)) => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn get(client: &Client, id: i64) -> Result<Party> {
    read(client, &format!("/api/parties/{id}"))
}

pub fn programme(client: &Client, id: i64) -> Result<Vec<Item>> {
    read::<List<Item>>(client, &format!("/api/parties/{id}/queue")).map(|l| l.0)
}

/// Whether this account may create one.
pub fn may_create(client: &Client) -> Result<bool> {
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    struct Me {
        is_admin: bool,
        permissions: Vec<String>,
    }
    let me: Me = read(client, "/api/auth/me")?;
    Ok(me.is_admin || me.permissions.iter().any(|p| p.starts_with("parties.") && p != "parties.read_public"))
}

/// Who `user` follows: those they may invite.
pub fn following(client: &Client, user: i64) -> Result<Vec<Followed>> {
    read::<List<Followed>>(client, &format!("/api/social/users/{user}/following")).map(|l| l.0)
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Followed {
    pub id: i64,
    pub username: String,
}

pub fn reactions(client: &Client) -> Result<Reactions> {
    read(client, "/api/parties/reactions")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_party_is_read_with_and_without_its_room() {
        let listed: Party = serde_json::from_value(json!({
            "id": 3, "name": "Soir", "status": "scheduled", "scheduledAt": "2027-01-02T20:00:00.000Z",
            "host": {"userId": 1, "username": "a"}, "item": null, "playlist": null, "memberCount": 0, "public": false, "cover": null
        }))
        .unwrap();
        assert!(listed.live.is_none() && listed.item.is_none() && !listed.live());
        let full: Party = serde_json::from_value(json!({
            "id": 3, "name": "Soir", "status": "live", "host": {"userId": 1, "username": "a"}, "policy": "host_only",
            "item": {"mediaId": 9, "mediaFileId": null, "episodeId": 4, "title": "Show S01E02", "mediaType": "series", "hidden": false},
            "guests": [{"userId": 2, "username": "b", "source": "invite"}],
            "live": {"rev": 7, "playback": {"state": "playing", "anchor": {"position": 12.5, "serverTimeMs": 1000}},
                     "members": [{"userId": 1, "username": "a", "deviceId": "x#party", "role": "host", "status": "ready"}],
                     "messages": [{"id": 1, "userId": null, "username": null, "text": "",
                                   "system": {"kind": "seeked", "by": "a", "args": {"position": 60}}, "sentAtMs": 1}]}
        }))
        .unwrap();
        let live = full.live.as_ref().unwrap();
        assert_eq!(live.playback.as_ref().unwrap().state, State::Playing);
        assert_eq!((live.members.len(), live.messages.len(), full.guests.len()), (1, 1, 1));
        let item = full.item.unwrap();
        assert_eq!(item.named(), json!({"mediaId": 9, "episodeId": 4}));
    }

    #[test]
    fn a_409_with_the_bare_party_is_a_stale_change() {
        assert_eq!(refusal(409, &json!({"id": 3, "name": "Soir"})).key, "party.error_stale");
        assert_eq!(refusal(500, &Value::Null).key, "");
    }

    #[test]
    fn a_join_is_asked_again_unless_the_party_refuses() {
        let ends = |status, key: &str| refusal(status, &json!({"message": key})).ends_the_join();
        assert!(ends(403, "party.error_no_access") && ends(404, "Not Found") && ends(409, "party.error_ended"));
        assert!(!ends(409, "party.error_no_connection") && !ends(503, "") && !Refusal::default().ends_the_join());
    }

    #[test]
    fn a_refusal_keeps_its_key_and_names() {
        let refused = refusal(409, &json!({"statusCode": 409, "message": "party.error_member_no_access", "usernames": ["b"]}));
        assert_eq!((refused.key.as_str(), refused.names), ("party.error_member_no_access", vec!["b".to_string()]));
    }
}
