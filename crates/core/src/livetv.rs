//! Live TV: the server's calls, the guide's time line, and the session of the channel watched.
//! A server without live TV answers 404, one that refuses it 403.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::api::{Client, Error, Result, encode};
use crate::models::{Kind, lossy};
use crate::playback::{Load, PlaybackError};

/// Seconds since 1970, read from the server's ISO dates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub i64);

impl Time {
    pub fn parse(iso: &str) -> Option<Self> {
        let number = |from: usize, to: usize| iso.get(from..to)?.parse::<i64>().ok();
        let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
        let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
        // Howard Hinnant's `days_from_civil`.
        let y = year - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let of_era = y - era * 400;
        let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
        Some(Self(days * 86_400 + hour * 3600 + minute * 60 + second))
    }

    pub fn iso(self) -> String {
        let (days, rest) = (self.0.div_euclid(86_400), self.0.rem_euclid(86_400));
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let of_era = z - era * 146_097;
        let year_of_era = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let m = (5 * of_year + 2) / 153;
        let day = of_year - (153 * m + 2) / 5 + 1;
        let month = if m < 10 { m + 3 } else { m - 9 };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z", rest / 3600, rest / 60 % 60, rest % 60)
    }
}

impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let iso = String::deserialize(d)?;
        Self::parse(&iso).ok_or_else(|| serde::de::Error::custom("not a date"))
    }
}

// ---- what the server sends ----

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Status {
    /// The account has at least one channel.
    pub available: bool,
    /// `None` on a server without recordings.
    pub recording: Option<Libraries>,
}

/// Where a recording would go: `ok`, `unset` or `no_access`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Libraries {
    pub series: String,
    pub movie: String,
    pub restricted: String,
}

impl Libraries {
    /// Whether a recording of a channel has somewhere to go.
    pub fn takes(&self, restricted: bool) -> bool {
        if restricted { self.restricted == "ok" } else { self.series == "ok" || self.movie == "ok" }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Channel {
    pub id: i64,
    pub name: String,
    pub number: Option<i64>,
    pub logo_path: Option<String>,
    pub guide_channel_id: Option<String>,
    pub favorite: bool,
    /// Records into the restricted library.
    pub restricted: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Program {
    pub starts_at: Time,
    pub ends_at: Time,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub season_number: Option<i32>,
    #[serde(default)]
    pub episode_number: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct GuidePage {
    #[serde(deserialize_with = "lossy")]
    pub channels: Vec<Channel>,
    /// By guide channel id: what servers before `channel_programs` send.
    pub programs: HashMap<String, Vec<Value>>,
    pub channel_programs: Option<HashMap<i64, Vec<Value>>>,
    pub page: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Scheduled,
    Recording,
    Importing,
    Done,
    Failed,
    #[default]
    #[serde(other)]
    Cancelled,
}

/// What the server lets this account do.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Can {
    pub edit: bool,
    pub stop: bool,
    pub delete: bool,
    pub retry: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Plan {
    /// `ok`, `trimmed` or `conflict`.
    pub status: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
    pub id: i64,
    #[serde(default)]
    pub channel_id: Option<i64>,
    #[serde(default)]
    pub channel_name: String,
    pub title: String,
    #[serde(default)]
    pub season_number: Option<i32>,
    #[serde(default)]
    pub episode_number: Option<i32>,
    #[serde(default)]
    pub media_type: Kind,
    pub starts_at: Time,
    #[serde(default)]
    pub pad_after: u32,
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub media_id: Option<i64>,
    #[serde(default)]
    pub media_file_id: Option<i64>,
    #[serde(default)]
    pub plan: Option<Plan>,
    #[serde(default)]
    pub mine: bool,
    #[serde(default)]
    pub rule_id: Option<i64>,
    #[serde(default)]
    pub can: Can,
}

impl Recording {
    /// Planned or running.
    pub fn active(&self) -> bool {
        matches!(self.state, State::Scheduled | State::Recording)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub mine: bool,
    #[serde(default)]
    pub any_channel: bool,
    #[serde(default)]
    pub channel_id: Option<i64>,
    #[serde(default)]
    pub channel_name: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, deserialize_with = "lossy")]
    pub upcoming: Vec<Recording>,
}

impl Rule {
    /// Ending the rule now would lose what is being recorded.
    pub fn recording(&self) -> bool {
        self.upcoming.iter().any(|r| r.state == State::Recording)
    }
}

/// The recordings and the series rules, read together.
#[derive(Clone, Debug, Default)]
pub struct Recordings {
    pub items: Vec<Recording>,
    pub rules: Vec<Rule>,
}

impl Recordings {
    /// The one of this airing; a failed or cancelled one leaves it free.
    pub fn of(&self, channel: i64, starts: Time) -> Option<&Recording> {
        let free = |r: &Recording| matches!(r.state, State::Failed | State::Cancelled);
        self.items.iter().find(|r| r.channel_id == Some(channel) && r.starts_at == starts && !free(r))
    }

    /// This airing's recording if the account asked for it: another one's is not theirs to cancel.
    pub fn mine(&self, channel: i64, starts: Time) -> Option<&Recording> {
        self.of(channel, starts).filter(|r| r.mine)
    }

    /// The account's rule for this show, as far as a client can tell.
    pub fn rule(&self, channel: i64, title: &str) -> Option<&Rule> {
        let on = |r: &Rule| r.any_channel || r.channel_id == Some(channel);
        self.rules.iter().find(|r| r.mine && r.title == title && on(r))
    }
}

// ---- calls ----

pub fn status(client: &Client) -> Result<Status> {
    client.get("/api/livetv/status")
}

#[derive(Deserialize)]
struct Items<T: serde::de::DeserializeOwned> {
    #[serde(deserialize_with = "lossy", bound = "")]
    items: Vec<T>,
}

pub fn recordings(client: &Client) -> Result<Recordings> {
    let items = client.get::<Items<Recording>>("/api/livetv/recordings")?.items;
    let rules = client.get::<Items<Rule>>("/api/livetv/recording-rules")?.items;
    Ok(Recordings { items, rules })
}

/// The whole lineup, favourites first then by number: the order of the guide and of zapping.
pub fn channels(client: &Client, filter: &Filter) -> Result<Vec<Channel>> {
    let query = filter.query();
    let path = if query.is_empty() { "/api/livetv/channels".into() } else { format!("/api/livetv/channels?{}", &query[1..]) };
    Ok(client.get::<crate::models::List<Channel>>(&path)?.0)
}

pub fn groups(client: &Client) -> Result<Vec<String>> {
    client.get("/api/livetv/channels/groups")
}

/// What narrows the lineup; `None` and `false` are no filter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub group: Option<String>,
    pub favorites: bool,
}

impl Filter {
    fn query(&self) -> String {
        let group = self.group.as_deref().map(|g| format!("&group={}", encode(g))).unwrap_or_default();
        format!("{group}{}", if self.favorites { "&favoritesOnly=true" } else { "" })
    }
}

/// Channels per guide page, the server's most.
pub const PAGE: usize = 50;

/// One page of the guide: each channel's programmes, in order.
pub type Listing = Vec<(i64, Vec<Program>)>;

/// `page` counts from 1. Converted here, off the screen's thread.
pub fn guide(client: &Client, from: Time, to: Time, filter: &Filter, page: usize) -> Result<Listing> {
    let (from, to, query) = (encode(&from.iso()), encode(&to.iso()), filter.query());
    let path = format!("/api/livetv/guide?from={from}&to={to}&page={page}&pageSize={PAGE}{query}");
    client.get::<GuidePage>(&path).map(GuidePage::listing)
}

pub fn set_favorite(client: &Client, channel: i64, on: bool) -> Result<()> {
    client.call("PUT", &format!("/api/livetv/channels/{channel}/prefs"), &json!({ "favorite": on }))
}

/// Why the server would not record.
#[derive(Debug)]
pub enum Refusal {
    NoLibrary,
    NoAccess,
    Other(Option<Error>),
}

/// The recordings the server planned with no tuner free for them.
fn conflicts(planned: &[Value]) -> bool {
    planned.iter().any(|r| r["plan"]["status"] == "conflict")
}

/// Records one airing, or its series; true when no tuner is free for it.
pub fn record(client: &Client, channel: i64, starts: Time, series: bool) -> std::result::Result<bool, Refusal> {
    let path = if series { "/api/livetv/recording-rules" } else { "/api/livetv/recordings" };
    let body = json!({"channelId": channel, "startsAt": starts.iso()});
    let (status, bytes) = client.exchange(client.turn(), "POST", path, Some(&body)).map_err(|e| Refusal::Other(Some(e)))?;
    let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    match (status, answer["code"].as_str()) {
        (200..300, _) => {
            let planned = if series { answer["upcoming"].as_array().cloned().unwrap_or_default() } else { vec![answer] };
            Ok(conflicts(&planned))
        }
        (_, Some("livetv_recording_no_library" | "livetv_recording_restricted")) => Err(Refusal::NoLibrary),
        (_, Some("livetv_recording_no_access")) => Err(Refusal::NoAccess),
        _ => Err(Refusal::Other(None)),
    }
}

/// Cancels, hides or deletes a recording: the server decides which by its state.
pub fn delete(client: &Client, id: i64) -> Result<()> {
    client.call("DELETE", &format!("/api/livetv/recordings/{id}"), &Value::Null)
}

pub fn stop(client: &Client, id: i64) -> Result<()> {
    client.call("POST", &format!("/api/livetv/recordings/{id}/stop"), &json!({}))
}

pub fn retry(client: &Client, id: i64) -> Result<()> {
    client.call("POST", &format!("/api/livetv/recordings/{id}/retry"), &json!({}))
}

/// The most a recording may run past its end, in minutes.
pub const MAX_PAD: u32 = 240;

pub fn extend(client: &Client, id: i64, pad_after: u32) -> Result<()> {
    client.call("PATCH", &format!("/api/livetv/recordings/{id}"), &json!({ "padAfter": pad_after.min(MAX_PAD) }))
}

pub fn enable_rule(client: &Client, id: i64, enabled: bool) -> Result<()> {
    client.call("PATCH", &format!("/api/livetv/recording-rules/{id}"), &json!({ "enabled": enabled }))
}

pub fn delete_rule(client: &Client, id: i64) -> Result<()> {
    client.call("DELETE", &format!("/api/livetv/recording-rules/{id}"), &Value::Null)
}

// ---- the guide ----

/// The programmes read so far of one stretch of time, by pages of the lineup.
#[derive(Default)]
pub struct Guide {
    pub from: Time,
    pub to: Time,
    pub filter: Filter,
    programs: HashMap<i64, Vec<Program>>,
    asked: HashSet<usize>,
}

impl Guide {
    pub fn new(from: Time, to: Time, filter: Filter) -> Self {
        Self { from, to, filter, ..Self::default() }
    }

    pub fn programs(&self, channel: i64) -> &[Program] {
        self.programs.get(&channel).map_or(&[], Vec::as_slice)
    }

    /// The pages to ask for so that these rows of the lineup can be shown, each only once.
    pub fn wanted(&mut self, rows: std::ops::Range<usize>) -> Vec<usize> {
        let pages = rows.start / PAGE..rows.end.div_ceil(PAGE);
        pages.map(|p| p + 1).filter(|&page| self.asked.insert(page)).collect()
    }

    /// A page that failed is asked for again.
    pub fn forget(&mut self, page: usize) {
        self.asked.remove(&page);
    }

    pub fn take(&mut self, page: Listing) {
        self.programs.extend(page);
    }
}

impl GuidePage {
    fn listing(mut self) -> Listing {
        let mut listing = Vec::new();
        for channel in &self.channels {
            let rows = match &mut self.channel_programs {
                Some(by_channel) => by_channel.remove(&channel.id),
                None => channel.guide_channel_id.as_ref().and_then(|id| self.programs.get(id).cloned()),
            };
            let mut programs: Vec<Program> = rows.into_iter().flatten().filter_map(|row| serde_json::from_value(row).ok()).collect();
            programs.sort_by_key(|p| p.starts_at);
            listing.push((channel.id, programs));
        }
        listing
    }
}

/// The programme on air at `at`, and the one after.
pub fn now_next(programs: &[Program], at: Time) -> (Option<&Program>, Option<&Program>) {
    let now = programs.iter().find(|p| p.starts_at <= at && at < p.ends_at);
    let next = programs.iter().find(|p| p.starts_at > at);
    (now, next)
}

/// A stretch of a channel's time line: a programme, by its place, or nothing known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub start: Time,
    pub end: Time,
    pub program: Option<usize>,
}

/// The time line of `from..to` with no hole: overlaps are cut, gaps are cells of their own.
pub fn cells(programs: &[Program], from: Time, to: Time) -> Vec<Cell> {
    let mut cells = Vec::new();
    let mut at = from;
    for (i, p) in programs.iter().enumerate() {
        let (start, end) = (p.starts_at.max(at), p.ends_at.min(to));
        if start >= end {
            continue;
        }
        if start > at {
            cells.push(Cell { start: at, end: start, program: None });
        }
        cells.push(Cell { start, end, program: Some(i) });
        at = end;
    }
    if at < to {
        cells.push(Cell { start: at, end: to, program: None });
    }
    cells
}

// ---- watching ----

/// The channel's session as the server opened it.
pub struct Tuned {
    pub channel: i64,
    pub load: Load,
    /// How far back the server keeps the channel.
    pub window: Duration,
}

pub enum Update {
    Opened(Box<Tuned>),
    Failed(PlaybackError),
}

/// How often a held session is read: the engine drops one nothing reads for 30 s.
const KEEP: Duration = Duration::from_secs(10);

/// Holds one channel open at a time: the last one asked for, released before the next is opened.
pub struct Tuner {
    asked: Sender<i64>,
    updates: Receiver<Update>,
    held: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

impl Tuner {
    /// `wake` is called when an update is ready.
    pub fn new(client: Arc<Client>, wake: fn()) -> Self {
        let (asked, inbox) = channel::<i64>();
        let (out, updates) = channel();
        let held = Arc::new(AtomicBool::new(false));
        let kept = held.clone();
        let worker = std::thread::spawn(move || work(&client, client.turn(), &inbox, &kept, &out, wake));
        Self { asked, updates, held, worker }
    }

    /// Also opens the same channel again.
    pub fn tune(&self, channel: i64) {
        // A finished worker has nothing left to be told.
        let _ = self.asked.send(channel);
    }

    /// For a paused player, which reads nothing once its cache is full: the server keeps the place.
    pub fn hold(&self, on: bool) {
        self.held.store(on, Ordering::Relaxed);
    }

    pub fn next(&self) -> Option<Update> {
        self.updates.try_recv().ok()
    }

    /// Releases the session; join it to know the server has heard.
    pub fn leave(self) -> JoinHandle<()> {
        self.worker
    }
}

fn work(client: &Client, turn: u64, inbox: &Receiver<i64>, held: &AtomicBool, out: &Sender<Update>, wake: fn()) {
    // The session and its playlist.
    let mut open: Option<(String, String)> = None;
    let mut next = inbox.recv().ok();
    while let Some(asked) = next.take() {
        // Held arrows ask for many: only the last is opened.
        let channel = inbox.try_iter().last().unwrap_or(asked);
        if let Some((session, _)) = open.take() {
            release(client, turn, &session);
        }
        let answer = play(client, turn, channel);
        if let Ok((session, _)) = &answer {
            open = Some((session.session_id.clone(), session.url.clone()));
        }
        // Another was asked meanwhile: this answer is nobody's.
        if let Some(late) = inbox.try_iter().last() {
            next = Some(late);
            continue;
        }
        let update = match answer {
            Ok((_, tuned)) => Update::Opened(Box::new(tuned)),
            Err(e) => Update::Failed(e),
        };
        if out.send(update).is_ok() {
            wake();
        }
        next = loop {
            match inbox.recv_timeout(KEEP) {
                Err(RecvTimeoutError::Timeout) => {
                    if let Some((_, playlist)) = open.as_ref().filter(|_| held.load(Ordering::Relaxed)) {
                        // One that fails shows when the player reads again.
                        let _ = client.exchange(turn, "GET", playlist, None);
                    }
                }
                asked => break asked.ok(),
            }
        };
    }
    if let Some((session, _)) = open {
        release(client, turn, &session);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayAnswer {
    session_id: String,
    url: String,
    #[serde(default)]
    dvr_window_seconds: f64,
}

fn play(client: &Client, turn: u64, channel: i64) -> std::result::Result<(PlayAnswer, Tuned), PlaybackError> {
    let path = format!("/api/livetv/channels/{channel}/play");
    let (status, bytes) = client.exchange(turn, "POST", &path, Some(&json!({})))?;
    if !(200..300).contains(&status) {
        return Err(refused(status, &serde_json::from_slice(&bytes).unwrap_or_default()));
    }
    let answer: PlayAnswer = serde_json::from_slice(&bytes).map_err(|_| PlaybackError::Server(status))?;
    let server = client.player_server().ok_or(PlaybackError::SignedOut)?;
    let load = Load {
        url: format!("{server}{}", answer.url),
        host: client.player_host(),
        start: 0.0,
        paused: false,
        audio_language: None,
        music: None,
        direct: false,
        crop: None,
    };
    let window = Duration::from_secs_f64(answer.dvr_window_seconds.max(0.0));
    Ok((answer, Tuned { channel, load, window }))
}

fn refused(status: u16, body: &Value) -> PlaybackError {
    let limit = body["limit"].as_u64().unwrap_or(0) as u32;
    match (status, body["code"].as_str()) {
        (409, Some("livetv_source_at_capacity" | "livetv_user_at_capacity")) => {
            PlaybackError::Capacity { transcode: false, limit, sessions: Vec::new() }
        }
        (409, Some("livetv_conversion_off")) => PlaybackError::ConversionOff,
        (404, _) => PlaybackError::FileMissing,
        (502 | 503, _) => PlaybackError::Unavailable,
        _ => PlaybackError::Server(status),
    }
}

fn release(client: &Client, turn: u64, session: &str) {
    let path = format!("/api/livetv/sessions/{}", encode(session));
    if let Err(e) = client.exchange(turn, "DELETE", &path, None) {
        // The engine drops a session nothing reads after 30 s.
        eprintln!("live tv: session not released: {e:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_goes_there_and_back() {
        for iso in ["1970-01-01T00:00:00.000Z", "2024-02-29T23:59:59.000Z", "2027-01-02T13:05:00.000Z"] {
            assert_eq!(Time::parse(iso).unwrap().iso(), iso);
        }
        assert_eq!(Time::parse("2027-01-02T00:00:00Z"), Some(Time(1_798_848_000)));
        assert_eq!(Time::parse("soon"), None);
    }

    fn program(start: i64, end: i64, title: &str) -> Value {
        json!({"startsAt": Time(start).iso(), "endsAt": Time(end).iso(), "title": title})
    }

    fn page(number: usize, by_channel: bool) -> GuidePage {
        let ids = (number - 1) * PAGE..number * PAGE;
        let channels: Vec<Value> = ids.clone().map(|i| json!({"id": i, "name": "c", "guideChannelId": format!("g{i}")})).collect();
        let rows = |i: usize| vec![program(100, 200, &format!("b{i}")), program(0, 100, "a")];
        let mut answer = json!({"channels": channels, "page": number, "programs": {}});
        if by_channel {
            answer["channelPrograms"] = ids.map(|i| (i.to_string(), json!(rows(i)))).collect::<serde_json::Map<_, _>>().into();
        } else {
            answer["programs"] = ids.map(|i| (format!("g{i}"), json!(rows(i)))).collect::<serde_json::Map<_, _>>().into();
        }
        serde_json::from_value(answer).unwrap()
    }

    #[test]
    fn each_page_of_the_guide_is_asked_once_and_keeps_its_programmes() {
        let mut guide = Guide::new(Time(0), Time(1000), Filter::default());
        assert_eq!(guide.wanted(0..8), [1]);
        assert_eq!(guide.wanted(0..8), [] as [usize; 0]);
        assert_eq!(guide.wanted(45..60), [2]);
        guide.forget(2);
        assert_eq!(guide.wanted(45..60), [2], "asked again after a failure");
        guide.take(page(1, true).listing());
        assert_eq!(guide.programs(3)[1].title, "b3", "in the order of their times");
        guide.take(page(2, false).listing());
        assert_eq!(guide.programs(60).len(), 2, "a server with programmes by guide channel only");
    }

    #[test]
    fn the_time_line_has_no_hole_and_no_overlap() {
        let programs: Vec<Program> = [program(-50, 100, "a"), program(200, 300, "b"), program(250, 500, "c")]
            .into_iter()
            .map(|p| serde_json::from_value(p).unwrap())
            .collect();
        let cell = |start, end, program| Cell { start: Time(start), end: Time(end), program };
        assert_eq!(
            cells(&programs, Time(0), Time(400)),
            [cell(0, 100, Some(0)), cell(100, 200, None), cell(200, 300, Some(1)), cell(300, 400, Some(2))]
        );
        assert_eq!(cells(&[], Time(0), Time(10)), [cell(0, 10, None)]);
        let titles = |at| {
            let (now, next) = now_next(&programs, Time(at));
            (now.map(|p| p.title.clone()), next.map(|p| p.title.clone()))
        };
        assert_eq!(titles(50), (Some("a".into()), Some("b".into())));
        assert_eq!(titles(150), (None, Some("b".into())));
    }

    #[test]
    fn a_recording_is_found_by_its_airing_while_it_counts() {
        let item = |id, state| {
            let row = json!({"id": id, "channelId": 1, "title": "Show", "startsAt": Time(60).iso(), "state": state});
            serde_json::from_value::<Recording>(row).unwrap()
        };
        let mut all = Recordings { items: vec![item(1, "failed"), item(2, "scheduled")], rules: Vec::new() };
        assert_eq!(all.of(1, Time(60)).map(|r| r.id), Some(2));
        assert_eq!(all.of(2, Time(60)).map(|r| r.id), None);
        all.items.pop();
        assert!(all.of(1, Time(60)).is_none(), "a failed one leaves the airing free");
        all.rules =
            vec![serde_json::from_value(json!({"id": 9, "title": "Show", "mine": true, "anyChannel": false, "channelId": 1})).unwrap()];
        assert!(all.rule(1, "Show").is_some() && all.rule(2, "Show").is_none());

        assert!(!all.rules[0].recording());
        all.rules[0].upcoming.push(item(3, "recording"));
        assert!(all.rules[0].recording(), "ending it loses what runs: asked first");

        all.items = vec![item(4, "scheduled")];
        assert!(all.mine(1, Time(60)).is_none(), "someone else's is not the account's to cancel");
        all.items[0].mine = true;
        assert_eq!(all.mine(1, Time(60)).map(|r| r.id), Some(4));
    }

    #[test]
    fn a_refused_channel_says_why() {
        let full = refused(409, &json!({"code": "livetv_source_at_capacity", "limit": 2}));
        assert_eq!(full, PlaybackError::Capacity { transcode: false, limit: 2, sessions: Vec::new() });
        assert_eq!(refused(503, &json!({"code": "livetv_channel_unavailable"})), PlaybackError::Unavailable);
        assert_eq!(refused(404, &Value::Null), PlaybackError::FileMissing);
    }
}
