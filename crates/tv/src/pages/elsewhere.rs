//! Titles the server knows outside the library, and asking for one.

use fliks_core::api::{Client, Error, encode};
use fliks_core::models::{Kind, List};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cmd, report};
use crate::{Message, Standing};

/// Under this many titles in the library, search also looks elsewhere.
pub const FEW: usize = 4;
const MOST: usize = 20;

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Hit {
    provider: String,
    external_id: String,
    pub media_type: Kind,
    pub title: String,
    pub poster_url: Option<String>,
    pub existing_media_id: Option<i64>,
    state: Option<String>,
    request_status: Option<String>,
    others_request_status: Option<String>,
}

impl Hit {
    /// `None`: the library has an entry nothing can be done with.
    pub fn standing(&self) -> Option<Standing> {
        let asked = |s: &Option<String>| matches!(s.as_deref(), Some("pending" | "approved" | "processing"));
        match self.state.as_deref() {
            Some("owned") => Some(Standing::Held),
            Some("wanted" | "downloading") => Some(Standing::Requested),
            Some(_) => None,
            None if self.existing_media_id.is_some() => Some(Standing::Held),
            None if self.request_status.as_deref() == Some("available") => Some(Standing::Held),
            None if asked(&self.request_status) || asked(&self.others_request_status) => Some(Standing::Requested),
            None => Some(Standing::Askable),
        }
    }

    pub fn same(&self, other: &Hit) -> bool {
        (&self.provider, &self.external_id, self.media_type) == (&other.provider, &other.external_id, other.media_type)
    }

    /// Shown as asked for while the request is on its way, and back if it fails.
    pub fn mark(&mut self, asked: bool) {
        self.request_status = asked.then(|| "pending".into());
    }
}

/// Films and shows in turn; nothing for who may not ask, or from a server that cannot.
pub fn search(c: &Client, text: &str) -> Vec<Hit> {
    // The right to ask has no field of its own: this route is refused without it.
    if c.get::<Value>("/api/requests/title-state?tmdbId=1&mediaType=movie").is_err() {
        return Vec::new();
    }
    let q = encode(text);
    let ask = |kind: &str| c.get::<List<Hit>>(&format!("/api/metadata/search/{kind}?q={q}")).map(|l| l.0).unwrap_or_default();
    let (films, shows) = std::thread::scope(|s| {
        let shows = s.spawn(|| ask("tv"));
        (ask("movie"), shows.join().expect("shows"))
    });
    in_turn(films, shows)
}

fn in_turn(films: Vec<Hit>, shows: Vec<Hit>) -> Vec<Hit> {
    let (mut films, mut shows) = (films.into_iter(), shows.into_iter());
    let pairs = std::iter::from_fn(|| Some((films.next(), shows.next())).filter(|p| p.0.is_some() || p.1.is_some()));
    pairs.flat_map(|p| [p.0, p.1]).flatten().filter(|h| h.standing().is_some()).take(MOST).collect()
}

/// What the web sends with its form left alone: the whole title, into the first library that takes it.
fn body(hit: &Hit, libraries: &[Value], first_profile: impl Fn(&str) -> Option<i64>) -> Value {
    let series = hit.media_type == Kind::Series;
    let kind = if series { "series" } else { "movie" };
    let mut body = json!({"mediaType": kind, "title": hit.title});
    match hit.external_id.parse::<i64>() {
        Ok(id) if hit.provider == "tmdb" => body["tmdbId"] = json!(id),
        _ => (body["provider"], body["externalId"]) = (json!(hit.provider), json!(hit.external_id)),
    }
    if series {
        body["monitorNewSeasons"] = json!(true);
    }
    let takes = |l: &&Value| l["mediaTypes"].as_array().is_some_and(|k| k.iter().any(|k| k == kind));
    if let Some(library) = libraries.iter().find(takes) {
        body["libraryId"] = library["id"].clone();
        // Who picks profiles must send them; the server ignores them from the others.
        for (field, default, list) in [
            ("qualityProfileId", "defaultQualityProfileId", "/api/profiles/quality?family=video"),
            ("languageProfileId", "defaultLanguageProfileId", "/api/profiles/language"),
        ] {
            if let Some(id) = library[default].as_i64().or_else(|| first_profile(list)) {
                body[field] = json!(id);
            }
        }
    }
    body
}

pub fn ask(c: &Client, hit: &Hit) -> report::Answer {
    let libraries = c.get::<List<Value>>("/api/libraries/mine")?.0;
    let first = |path: &str| c.get::<List<Value>>(path).ok()?.0.first()?["id"].as_i64();
    report::post(c, "/api/requests", &body(hit, &libraries, first))
}

/// What the answer says to the person, and whether the title now counts as asked for.
pub fn outcome(answer: report::Answer) -> (Cmd, bool) {
    let quota = |body: &[u8]| serde_json::from_slice::<Value>(body).is_ok_and(|v| v["key"] == "requests.quotaExceeded");
    match answer {
        Ok((200..300, _)) => (Cmd::Toast(Message::Requested), true),
        Ok((409, _)) => (Cmd::Toast(Message::AlreadyRequested), true),
        Ok((403, body)) if quota(&body) => (Cmd::Toast(Message::RequestLimit), false),
        Err(Error::SignedOut) => (Cmd::SignIn, false),
        _ => (Cmd::ActionFailed, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(fields: Value) -> Hit {
        let mut base = json!({"provider": "tmdb", "externalId": "7", "mediaType": "movie", "title": "Sintel"});
        base.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn a_hit_says_what_the_server_says() {
        let standing = |fields| hit(fields).standing();
        assert!(standing(json!({})) == Some(Standing::Askable));
        assert!(standing(json!({"requestStatus": "declined"})) == Some(Standing::Askable));
        assert!(standing(json!({"requestStatus": "pending"})) == Some(Standing::Requested));
        assert!(standing(json!({"othersRequestStatus": "approved"})) == Some(Standing::Requested));
        assert!(standing(json!({"existingMediaId": 3, "state": "owned"})) == Some(Standing::Held));
        assert!(standing(json!({"existingMediaId": 3, "state": "wanted"})) == Some(Standing::Requested));
        assert!(standing(json!({"existingMediaId": 3, "state": "missing"})).is_none());
        assert!(standing(json!({"existingMediaId": 3})) == Some(Standing::Held), "a server without `state`");
    }

    #[test]
    fn a_request_takes_the_first_library_and_its_profiles() {
        let libraries =
            [json!({"id": 1, "mediaTypes": ["album"]}), json!({"id": 2, "mediaTypes": ["movie", "series"], "defaultQualityProfileId": 4})];
        let film = body(&hit(json!({})), &libraries, |_| Some(9));
        assert_eq!(
            film,
            json!({"mediaType": "movie", "title": "Sintel", "tmdbId": 7, "libraryId": 2, "qualityProfileId": 4, "languageProfileId": 9})
        );
        let show = body(&hit(json!({"mediaType": "series", "provider": "tvdb"})), &[], |_| None);
        assert_eq!(
            show,
            json!({"mediaType": "series", "title": "Sintel", "provider": "tvdb", "externalId": "7", "monitorNewSeasons": true})
        );
    }

    #[test]
    fn films_and_shows_take_turns() {
        let titled = |t: &str| hit(json!({"title": t}));
        let all = in_turn(vec![titled("a"), titled("c"), titled("d")], vec![titled("b")]);
        assert_eq!(all.iter().map(|h| h.title.as_str()).collect::<Vec<_>>(), ["a", "b", "c", "d"]);
    }

    #[test]
    fn only_a_refused_request_stays_askable() {
        let answered = |status, body: &str| outcome(Ok((status, body.as_bytes().to_vec()))).1;
        assert!(answered(201, "{}") && answered(409, "{}"));
        assert!(!answered(403, r#"{"key":"requests.quotaExceeded"}"#) && !answered(400, "{}"));
    }
}
