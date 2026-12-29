//! The account's video queue: a system playlist, so every device of the account sees the same one.

use serde_json::{Value, json};

use crate::api::{Client, Error, Result, VIDEOS};
use crate::models::{Entry, List};
use crate::music::Playlist;

pub const LISTS: &str = "/api/playlists";
const DUPLICATE: &str = "errors.media_already_in_playlist";

/// Where the rows of a playlist are read.
pub fn items(list: i64) -> String {
    format!("{LISTS}/{list}/items")
}

/// The queue among the account's playlists, once it has one.
pub fn find(lists: Vec<Playlist>) -> Option<Playlist> {
    lists.into_iter().find(Playlist::is_queue)
}

/// Its id is new after each clear: never kept apart from the rows read with it.
pub struct Queue {
    pub list: i64,
    pub rows: Vec<Entry>,
}

pub fn read(client: &Client) -> Result<Option<Queue>> {
    let Some(list) = find(client.get_of::<List<Playlist>>(VIDEOS, LISTS)?.0) else { return Ok(None) };
    client.accept_queue();
    let rows = client.get_of::<List<Entry>>(VIDEOS, &items(list.id))?.0;
    Ok(Some(Queue { list: list.id, rows }))
}

/// What is added: a film or a whole show, a season, one episode, or a collection's films.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Add {
    Media(i64),
    Season(i64),
    Episode(i64),
    Collection(i64),
}

impl Add {
    fn body(self) -> Value {
        match self {
            Self::Media(id) => json!({"mediaId": id}),
            Self::Season(id) => json!({"seasonId": id}),
            Self::Episode(id) => json!({"episodeId": id}),
            Self::Collection(id) => json!({"collectionId": id}),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Added {
    Yes,
    Already,
    /// The server is older than the queue: it is not offered again on this account.
    NoQueue,
}

/// Find-or-create first, each time. `name` is what older apps show for the list.
pub fn add(client: &Client, name: &str, what: Add) -> Result<Added> {
    let turn = client.turn();
    let (status, answer) = client.exchange(turn, "POST", LISTS, Some(&json!({"name": name, "queue": "video"})))?;
    // An older server refuses the key it does not know.
    if status == 400 {
        client.refuse_queue(turn);
        return Ok(Added::NoQueue);
    }
    let list = id_of(status, &answer)?;
    let (status, answer) = client.exchange(turn, "POST", &items(list), Some(&what.body()))?;
    let body: Value = serde_json::from_slice(&answer).unwrap_or_default();
    match status {
        200..300 if body["added"] == 0 => Ok(Added::Already),
        200..300 => Ok(Added::Yes),
        400 if body["message"] == DUPLICATE => Ok(Added::Already),
        _ => Err(Error::Status(status)),
    }
}

fn id_of(status: u16, answer: &[u8]) -> Result<i64> {
    if !(200..300).contains(&status) {
        return Err(Error::Status(status));
    }
    serde_json::from_slice::<Value>(answer).ok().and_then(|v| v["id"].as_i64()).ok_or_else(|| Error::Decode("no playlist id".into()))
}

/// A row already gone, or a queue cleared elsewhere, is what was wanted.
pub fn remove(client: &Client, list: i64, row: i64) -> Result<()> {
    match client.exchange(client.turn(), "DELETE", &format!("{}/{row}", items(list)), None)?.0 {
        200..300 | 404 => Ok(()),
        status => Err(Error::Status(status)),
    }
}

/// `all` with the rows of `shown` in that order; a row not in `shown` keeps its place.
pub fn order(all: &[i64], shown: &[i64]) -> Vec<i64> {
    let mut next = shown.iter();
    all.iter().map(|id| if shown.contains(id) { *next.next().unwrap_or(id) } else { *id }).collect()
}

/// Puts the rows `shown` in this order. The server takes the whole order, and refuses a stale one.
pub fn reorder(client: &Client, shown: &[i64]) -> Result<()> {
    let Some(queue) = read(client)? else { return Ok(()) };
    let all: Vec<i64> = queue.rows.iter().map(|r| r.item_id).collect();
    client.call("PUT", &format!("{}/order", items(queue.list)), &json!({"itemIds": order(&all, shown)}))
}

/// What a `DELETE` of empties the queue, once the account has one; the next add makes a new one.
pub fn current(client: &Client) -> Result<Option<String>> {
    Ok(find(client.get_of::<List<Playlist>>(VIDEOS, LISTS)?.0).map(|list| format!("{LISTS}/{}", list.id)))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::api::tests::{client, serve};

    #[test]
    fn the_queue_and_its_rows_are_read_from_the_contract() {
        let base = serve(|target, _, _| match target {
            "GET /api/playlists" => (200, r#"[{"id":3,"name":"Mine"},{"id":9,"name":"Queue","queue":"video","itemCount":2}]"#.into()),
            "GET /api/playlists/9/items" => {
                let film = r#"{"itemId":40,"position":0,"media":{"id":1,"title":"A","type":"movie"},"episode":null,"watched":false,"progressPercent":30}"#;
                let gone = r#"{"itemId":41,"media":null}"#;
                let episode = r#"{"itemId":42,"media":{"id":2,"title":"B","type":"series"},"episode":{"id":7,"episodeNumber":3,"season":{"seasonNumber":2}}}"#;
                (200, format!("[{film},{gone},{episode}]"))
            }
            _ => (404, "{}".into()),
        });
        let queue = read(&client("watch-queue-read", &base, Some(("a", "r")))).unwrap().unwrap();
        assert_eq!(queue.list, 9);
        assert_eq!(queue.rows.iter().map(|r| r.item_id).collect::<Vec<_>>(), [40, 42], "a row with no title is skipped");
    }

    #[test]
    fn an_add_finds_or_creates_the_queue_then_appends() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            match target {
                "POST /api/playlists" => (200, r#"{"id":9,"queue":"video"}"#.into()),
                "POST /api/playlists/9/items" if body.contains("seasonId") => (201, r#"{"added":0}"#.into()),
                "POST /api/playlists/9/items" if body.contains("episodeId") => (400, format!(r#"{{"message":"{DUPLICATE}"}}"#)),
                "POST /api/playlists/9/items" => (201, r#"{"added":1}"#.into()),
                _ => (404, "{}".into()),
            }
        });
        let c = client("watch-queue-add", &base, Some(("a", "r")));
        assert_eq!(add(&c, "Queue", Add::Media(1)).unwrap(), Added::Yes);
        assert_eq!(add(&c, "Queue", Add::Season(5)).unwrap(), Added::Already);
        assert_eq!(add(&c, "Queue", Add::Episode(7)).unwrap(), Added::Already);
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0], r#"POST /api/playlists {"name":"Queue","queue":"video"}"#);
        assert_eq!(asked[1], r#"POST /api/playlists/9/items {"mediaId":1}"#);
        assert!(c.has_queue());
    }

    #[test]
    fn a_new_order_is_sent_whole_and_a_row_not_shown_keeps_its_place() {
        assert_eq!(order(&[1, 2, 3, 4], &[4, 1, 3]), [4, 2, 1, 3]);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            let row = |id| format!(r#"{{"itemId":{id},"media":{{"id":{id},"title":"A","type":"movie"}}}}"#);
            match target {
                "GET /api/playlists" => (200, r#"[{"id":9,"queue":"video","name":"Queue"}]"#.into()),
                "GET /api/playlists/9/items" => (200, format!("[{},{},{}]", row(40), row(41), row(42))),
                "PUT /api/playlists/9/items/order" => (400, "{}".into()),
                _ => (404, "{}".into()),
            }
        });
        let c = client("watch-queue-order", &base, Some(("a", "r")));
        assert!(reorder(&c, &[42, 40]).is_err(), "a refusal is said");
        assert_eq!(asked.lock().unwrap().last().unwrap(), r#"PUT /api/playlists/9/items/order {"itemIds":[42,41,40]}"#);
    }

    #[test]
    fn an_older_server_is_offered_no_queue_again_and_a_gone_row_is_no_error() {
        let base = serve(|target, _, _| match target {
            "POST /api/playlists" => (400, r#"{"message":["property queue should not exist"]}"#.into()),
            _ => (404, "{}".into()),
        });
        let c = client("watch-queue-old", &base, Some(("a", "r")));
        assert!(c.has_queue());
        assert_eq!(add(&c, "Queue", Add::Media(1)).unwrap(), Added::NoQueue);
        assert!(!c.has_queue());
        c.accept_queue();
        assert!(c.has_queue());
        assert!(remove(&c, 9, 40).is_ok());
    }
}
