//! Titles the server knows outside the library, and asking for one.

use std::time::{Duration, Instant};

use fliks_core::api::{Client, Error, encode};
use fliks_core::focus::Key;
use fliks_core::models::{Kind, List};
use serde::Deserialize;
use serde_json::{Value, json};

use super::choice::ChoicePage;
use super::{Cmd, Cx, Page, report};
use crate::sheet::row;
use crate::{AppWindow, Message, Note, Row, Screen, Standing, Title};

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
    pub year: Option<i64>,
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

    /// Tells apart two titles of one name.
    pub fn named(&self) -> String {
        match self.year {
            Some(year) => format!("{} ({year})", self.title),
            None => self.title.clone(),
        }
    }

    fn kind(&self) -> &'static str {
        if self.media_type == Kind::Series { "series" } else { "movie" }
    }

    fn tmdb(&self) -> Option<i64> {
        self.external_id.parse().ok().filter(|_| self.provider == "tmdb")
    }

    pub fn same(&self, other: &Hit) -> bool {
        (&self.provider, &self.external_id, self.media_type) == (&other.provider, &other.external_id, other.media_type)
    }

    /// Shown as asked for while the request is on its way, and back if it fails.
    pub fn mark(&mut self, asked: bool) {
        self.request_status = asked.then(|| "pending".into());
    }
}

/// Films and shows in turn, and the person's libraries; nothing for who may not ask, or from a server that cannot.
pub fn search(c: &Client, text: &str) -> (Vec<Hit>, Vec<Value>) {
    // The right to ask has no field of its own: this route is refused without it.
    if c.get::<Value>("/api/requests/title-state?tmdbId=1&mediaType=movie").is_err() {
        return Default::default();
    }
    let Ok(libraries) = c.get::<List<Value>>("/api/libraries/mine") else { return Default::default() };
    let q = encode(text);
    let ask = |kind: &str| c.get::<List<Hit>>(&format!("/api/metadata/search/{kind}?q={q}")).map(|l| l.0).unwrap_or_default();
    let (films, shows) = std::thread::scope(|s| {
        let shows = s.spawn(|| ask("tv"));
        (ask("movie"), shows.join().expect("shows"))
    });
    (in_turn(films, shows), libraries.0)
}

/// Those that take this kind of title.
pub fn takes(libraries: &[Value], kind: Kind) -> Vec<Value> {
    let kind = if kind == Kind::Series { "series" } else { "movie" };
    let takes = |l: &&Value| l["mediaTypes"].as_array().is_some_and(|k| k.iter().any(|k| k == kind));
    libraries.iter().filter(takes).cloned().collect()
}

/// The regular seasons of a show, in order: specials are not one.
pub fn seasons(c: &Client, hit: &Hit) -> fliks_core::api::Result<Vec<i64>> {
    let path = format!("/api/metadata/{}/tv/{}/season-stubs", encode(&hit.provider), encode(&hit.external_id));
    let stubs = c.get::<List<Value>>(&path)?.0;
    let mut numbers: Vec<i64> = stubs.iter().filter_map(|s| s["seasonNumber"].as_i64()).filter(|n| *n > 0).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

fn in_turn(films: Vec<Hit>, shows: Vec<Hit>) -> Vec<Hit> {
    let (mut films, mut shows) = (films.into_iter(), shows.into_iter());
    let pairs = std::iter::from_fn(|| Some((films.next(), shows.next())).filter(|p| p.0.is_some() || p.1.is_some()));
    pairs.flat_map(|p| [p.0, p.1]).flatten().filter(|h| h.standing().is_some()).take(MOST).collect()
}

/// What `SeasonsPage` answers with, besides the number of the first season.
pub const ALL: usize = 0;
pub const NO_CHOICE: usize = usize::MAX;
/// An OK this soon after the list filled was aimed at the empty one.
const SETTLE: Duration = Duration::from_millis(500);

/// The first season or all of them, open before the seasons are known: the press shows at once.
pub struct SeasonsPage {
    hit: Hit,
    list: ChoicePage,
    /// The first season's number, and when the list filled.
    filled: Option<(i64, Instant)>,
}

impl SeasonsPage {
    pub fn new(hit: Hit) -> Self {
        let list = ChoicePage::new(Title::Seasons, Vec::new()).with_subtitle(hit.named()).with_note(Note::PleaseWait);
        Self { hit, list, filled: None }
    }

    /// `false` when there is nothing to pick.
    fn fill(&mut self, numbers: &[i64], now: Instant) -> bool {
        let [first, _, ..] = *numbers else { return false };
        let all = Row { title: Title::AllSeasons, text: numbers.len().to_string().into(), ..row() };
        let rows = vec![Row { title: Title::FirstSeason, ..row() }, all];
        self.list = ChoicePage::new(Title::Seasons, rows).with_subtitle(self.hit.named());
        self.filled = Some((first, now));
        true
    }

    /// What OK picks: nothing before the list is there to be read.
    fn pick(&self, now: Instant) -> Option<usize> {
        let (first, _) = self.filled.filter(|f| now.saturating_duration_since(f.1) >= SETTLE)?;
        Some(if self.list.current()? == 0 { usize::try_from(first).ok()? } else { ALL })
    }
}

impl Page for SeasonsPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        if self.filled.is_some() {
            return;
        }
        let hit = self.hit.clone();
        cx.fetch(
            move |c| seasons(c, &hit),
            |page: &mut Self, cx, numbers| {
                if !page.fill(&numbers, Instant::now()) && cx.id == cx.top {
                    cx.cmds.push(Cmd::Chosen(NO_CHOICE));
                }
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Ok => cx.cmds.extend(self.pick(Instant::now()).map(Cmd::Chosen)),
            _ => self.list.key(key, cx),
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        self.list.render(window, cx);
    }
}

/// `season` alone, or the whole title. No `monitorNewSeasons`: servers before 7.4.0 refuse it.
fn body(hit: &Hit, library: Option<&Value>, season: Option<i64>, first_profile: impl Fn(&str) -> Option<i64>) -> Value {
    let mut body = json!({"mediaType": hit.kind(), "title": hit.title});
    match hit.tmdb() {
        Some(id) => body["tmdbId"] = json!(id),
        None => (body["provider"], body["externalId"]) = (json!(hit.provider), json!(hit.external_id)),
    }
    if let Some(season) = season {
        body["seasons"] = json!([season]);
    }
    if let Some(library) = library {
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

/// Whether the server's state of a title lists what was asked.
fn listed(state: &Value, season: Option<i64>) -> bool {
    let among = |n| state["requestedSeasons"].as_array().is_some_and(|a| a.iter().any(|s| s.as_i64() == Some(n)));
    state["requested"] == true || season.is_some_and(among)
}

pub fn ask(c: &Client, hit: &Hit, library: Option<&Value>, season: Option<i64>) -> report::Answer {
    let first = |path: &str| c.get::<List<Value>>(path).ok()?.0.first()?["id"].as_i64();
    let answer = report::post(c, "/api/requests", &body(hit, library, season, first));
    // Adding can outlast the wait: the server says whether the request got there.
    if matches!(answer, Err(Error::Offline(_))) {
        let state = match hit.tmdb() {
            Some(id) => format!("mediaType={}&tmdbId={id}", hit.kind()),
            None => format!("mediaType={}&provider={}&externalId={}", hit.kind(), encode(&hit.provider), encode(&hit.external_id)),
        };
        if c.get::<Value>(&format!("/api/requests/title-state?{state}")).is_ok_and(|v| listed(&v, season)) {
            return Ok((202, Vec::new()));
        }
    }
    answer
}

/// What the answer says to the person, and whether the title now counts as asked for.
pub fn outcome(answer: report::Answer) -> (Cmd, bool) {
    let says = |body: &[u8]| serde_json::from_slice::<Value>(body).unwrap_or_default();
    let quota = |body: &[u8]| says(body)["key"] == "requests.quotaExceeded";
    match answer {
        // Accepted with nobody looking: it is being added already.
        Ok((200..300, body)) if matches!(says(&body)["status"].as_str(), Some("approved" | "processing" | "available")) => {
            (Cmd::Toast(Message::Added), true)
        }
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
    fn a_request_names_its_library_its_profiles_and_at_most_one_season() {
        let libraries =
            [json!({"id": 1, "mediaTypes": ["album"]}), json!({"id": 2, "mediaTypes": ["movie", "series"], "defaultQualityProfileId": 4})];
        let takes = takes(&libraries, Kind::Movie);
        let film = body(&hit(json!({})), takes.first(), None, |_| Some(9));
        assert_eq!(
            film,
            json!({"mediaType": "movie", "title": "Sintel", "tmdbId": 7, "libraryId": 2, "qualityProfileId": 4, "languageProfileId": 9})
        );
        let show = hit(json!({"mediaType": "series", "provider": "tvdb"}));
        let whole = json!({"mediaType": "series", "title": "Sintel", "provider": "tvdb", "externalId": "7"});
        assert_eq!(body(&show, None, None, |_| None), whole);
        assert_eq!(body(&show, None, Some(1), |_| None)["seasons"], json!([1]));
    }

    #[test]
    fn a_hit_is_named_with_its_year() {
        assert_eq!(hit(json!({"year": 2010})).named(), "Sintel (2010)");
        assert_eq!(hit(json!({})).named(), "Sintel");
    }

    #[test]
    fn a_request_that_got_there_is_read_in_the_title_s_state() {
        assert!(listed(&json!({"requested": true}), None));
        assert!(listed(&json!({"requested": false, "requestedSeasons": [1]}), Some(1)));
        assert!(!listed(&json!({"requested": false, "requestedSeasons": [2]}), Some(1)));
        assert!(!listed(&json!({"requested": false, "requestedSeasons": [1]}), None));
    }

    #[test]
    fn films_and_shows_take_turns() {
        let titled = |t: &str| hit(json!({"title": t}));
        let all = in_turn(vec![titled("a"), titled("c"), titled("d")], vec![titled("b")]);
        assert_eq!(all.iter().map(|h| h.title.as_str()).collect::<Vec<_>>(), ["a", "b", "c", "d"]);
    }

    #[test]
    fn ok_on_the_seasons_waits_for_them_to_be_read() {
        let mut cx = Cx::test();
        let mut page = SeasonsPage::new(hit(json!({"mediaType": "series"})));
        let shown = Instant::now();
        assert_eq!(page.pick(shown + SETTLE), None, "not there yet");
        assert!(!page.fill(&[1], shown), "one season: nothing to pick");
        assert!(page.fill(&[2, 3], shown));
        assert_eq!(page.pick(shown + SETTLE / 2), None);
        assert_eq!(page.pick(shown + SETTLE), Some(2), "the first season there is");
        page.key(Key::Down, &mut cx);
        assert_eq!(page.pick(shown + SETTLE), Some(ALL));
    }

    #[test]
    fn only_a_refused_request_stays_askable() {
        let answered = |status, body: &str| outcome(Ok((status, body.as_bytes().to_vec()))).1;
        assert!(answered(201, "{}") && answered(409, "{}"));
        let told = |body: &str| matches!(outcome(Ok((201, body.into()))).0, Cmd::Toast(Message::Added));
        assert!(told(r#"{"status":"approved"}"#) && !told(r#"{"status":"pending"}"#) && !told(""));
        assert!(!answered(403, r#"{"key":"requests.quotaExceeded"}"#) && !answered(400, "{}"));
    }
}
