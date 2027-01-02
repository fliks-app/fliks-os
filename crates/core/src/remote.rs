//! Being driven from another Fliks app: this device registers as a target, then asks for its commands.

use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::api::{Client, Error, encode};
use crate::boxes::{BoxState, Reporter};
use crate::focus::Key;
use crate::karaoke::Mode;
use crate::music::queue::Repeat;

/// Between two requests to a server that does not hold them.
const POLL: Duration = Duration::from_secs(2);
/// Under the client's 20 s limit and the 30 s after which a device counts as gone.
const HELD: &str = "&wait=15";
/// How often a held request looks whether its account is still the one in use.
const CHECK: Duration = Duration::from_millis(250);
/// The longest text a phone types or is told.
const TEXT: usize = 512;
const ACTIONS: [&str; 16] = [
    "load",
    "browse",
    "play",
    "pause",
    "playpause",
    "stop",
    "seek",
    "volume",
    "mute",
    "next",
    "audio",
    "subtitle",
    "quality",
    "key",
    "text",
    "karaoke",
];

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Load(Load),
    Listen(Listen),
    /// Show the page of a title.
    Browse {
        media: i64,
        series: bool,
    },
    Play,
    Pause,
    Toggle,
    Stop,
    Seek(f64),
    /// 0 to 1.
    Volume(f64),
    Mute(bool),
    Next,
    /// The karaoke stage of the music and its mix; what is `None` is left as it is.
    Karaoke {
        stage: Option<bool>,
        mode: Option<Mode>,
        /// The voice's level in `Guide`.
        level: Option<f32>,
        /// Semitones.
        pitch: Option<i32>,
    },
    /// Position in the file's audio list.
    Audio(usize),
    /// A [`crate::tracks::Subtitle::key`], or none.
    Subtitle(Option<String>),
    /// `None` lets the server decide.
    Quality(Option<String>),
    /// A button of a remote.
    Key(Key),
    /// The whole text of the field `field`.
    Text {
        field: String,
        text: String,
        submit: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Load {
    pub media: i64,
    pub episode: Option<i64>,
    pub file: Option<i64>,
    /// `None` resumes where the server says.
    pub at: Option<f64>,
    pub paused: bool,
    pub audio: Option<usize>,
    /// `Some(None)` asks for no subtitle.
    pub subtitle: Option<Option<String>>,
}

/// Music to play: the queue of the sender, in its order. Without `items`, the whole album.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listen {
    pub album: i64,
    pub items: Vec<i64>,
    pub index: usize,
    pub shuffled: bool,
    pub repeat: Repeat,
    pub at: f64,
    pub paused: bool,
    /// An episode or an audiobook: `items` is the one to play.
    pub spoken: bool,
}

/// A command of another app, and the account it came to, which alone may answer it.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub id: String,
    pub turn: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Command {
        id: Asked,
        action: Action,
    },
    /// Another device took this playback session over.
    Superseded(String),
    /// The account's queue may no longer be what was read.
    QueueChanged,
    /// The server answers again after it could not be reached.
    Reachable,
}

/// What became of a command, for the app that sent it.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub id: Asked,
    pub refused: Option<&'static str>,
}

fn audio_index(v: &Value) -> Option<usize> {
    v["trackId"].as_str()?.strip_prefix("audio-")?.parse().ok()
}

fn subtitle(v: &Value) -> Option<String> {
    v["subtitleId"].as_str().map(Into::into)
}

/// `None` for what cannot be read.
fn music(v: &Value) -> Option<Listen> {
    let queue = v["queue"]["itemIds"].as_array().filter(|ids| !ids.is_empty());
    let items = match queue {
        Some(ids) => ids.iter().map(Value::as_i64).collect::<Option<_>>()?,
        None => v["itemId"].as_i64().into_iter().collect::<Vec<_>>(),
    };
    Some(Listen {
        album: v["mediaId"].as_i64()?,
        index: queue.and(v["queue"]["index"].as_u64()).unwrap_or(0) as usize,
        items,
        shuffled: v["shuffle"] == true,
        repeat: v["repeat"].as_str().map(Repeat::named).unwrap_or_default(),
        at: v["positionSeconds"].as_f64().unwrap_or(0.0),
        paused: v["paused"] == true,
        spoken: matches!(v["kind"].as_str(), Some("book" | "podcast")),
    })
}

/// Slint names special keys with control and private-use characters.
pub fn typable(c: char) -> bool {
    !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c)
}

fn key(name: &str) -> Option<Key> {
    Some(match name {
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "ok" => Key::Ok,
        "back" => Key::Back,
        "home" => Key::Home,
        "playpause" => Key::PlayPause,
        "volume_up" => Key::VolumeUp,
        "volume_down" => Key::VolumeDown,
        "mute" => Key::Mute,
        _ => return None,
    })
}

/// The action of a command, or why it is refused.
fn action(v: &Value) -> Result<Action, &'static str> {
    const BAD: &str = "bad_args";
    let video = |field: &str| matches!(v[field].as_str(), None | Some("movie" | "series"));
    Ok(match v["action"].as_str().unwrap_or_default() {
        "load" if v["kind"] == "album" => Action::Listen(music(v).ok_or(BAD)?),
        "load" if matches!(v["kind"].as_str(), Some("book" | "podcast")) => {
            Action::Listen(music(v).filter(|l| !l.items.is_empty()).ok_or(BAD)?)
        }
        "load" if !video("kind") => return Err("unsupported_load"),
        "load" => Action::Load(Load {
            media: v["mediaId"].as_i64().ok_or(BAD)?,
            episode: v["episodeId"].as_i64(),
            file: v["mediaFileId"].as_i64(),
            at: v["positionSeconds"].as_f64(),
            paused: v["paused"] == true,
            audio: audio_index(v),
            subtitle: v.get("subtitleId").map(|_| subtitle(v)),
        }),
        "browse" if !video("mediaType") => return Err("unsupported_browse"),
        "browse" => Action::Browse { media: v["mediaId"].as_i64().ok_or(BAD)?, series: v["mediaType"] == "series" },
        "play" => Action::Play,
        "pause" => Action::Pause,
        "playpause" => Action::Toggle,
        "stop" => Action::Stop,
        "seek" => Action::Seek(v["positionSeconds"].as_f64().ok_or(BAD)?),
        "volume" => Action::Volume(v["level"].as_f64().ok_or(BAD)?),
        "mute" => Action::Mute(v["muted"].as_bool().ok_or(BAD)?),
        "next" => Action::Next,
        // The box cannot change the key.
        "karaoke" => {
            let mode = v["stemMode"].as_str().and_then(Mode::named);
            let pitch = v["pitch"].as_i64().map(|p| p.clamp(-12, 12) as i32);
            Action::Karaoke { stage: v["stage"].as_bool(), mode, level: v["level"].as_f64().map(|l| l as f32), pitch }
        }
        "audio" => Action::Audio(audio_index(v).ok_or("no_track")?),
        "subtitle" => Action::Subtitle(subtitle(v)),
        "quality" => Action::Quality(Some(v["qualityId"].as_str().ok_or(BAD)?).filter(|q| *q != "auto").map(Into::into)),
        "key" => Action::Key(v["key"].as_str().and_then(key).ok_or(BAD)?),
        "text" => Action::Text {
            field: v["fieldId"].as_str().ok_or(BAD)?.into(),
            text: v["text"].as_str().ok_or(BAD)?.chars().filter(|&c| typable(c)).take(TEXT).collect(),
            submit: v["submit"] == true,
        },
        _ => return Err("unsupported_action"),
    })
}

/// What the screen does, for the phones of the account.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenState {
    pub active: bool,
    pub field: Option<TypedField>,
}

/// A text field on screen.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TypedField {
    id: String,
    kind: &'static str,
    secret: bool,
    text: Option<String>,
}

impl TypedField {
    /// A secret text is not kept.
    pub fn new(id: String, kind: &'static str, secret: bool, text: &str) -> Self {
        Self { id, kind, secret, text: (!secret).then(|| text.chars().take(TEXT).collect()) }
    }
}

/// What the server last heard of the screen, since one registration.
#[derive(Default)]
struct Said {
    registration: u64,
    screen: Option<ScreenState>,
    /// A server without the route.
    old: bool,
}

impl Said {
    fn tell(&mut self, client: &Client, screen: ScreenState) {
        let registration = client.registrations();
        if self.registration != registration {
            *self = Self { registration, ..Self::default() };
        }
        if self.old || self.screen.as_ref() == Some(&screen) || !client.signed_in() {
            return;
        }
        let Some(target) = client.target() else { return };
        let body = json!({"targetId": target, "active": screen.active, "field": screen.field});
        match client.exchange(client.turn(), "PUT", "/api/remote/screen", Some(&body)) {
            Ok((404, answer))
                if serde_json::from_slice::<Value>(&answer).map_or(true, |a| a["message"] != "remote.error_device_offline") =>
            {
                self.old = true;
            }
            Ok((status, _)) if !Error::Status(status).passes() => self.screen = Some(screen),
            _ => {}
        }
    }
}

/// Tells the server of the latest of `screens`, on a thread of its own, for as long as the app does.
pub fn say(client: &Client, screens: Receiver<ScreenState>) {
    let mut said = Said::default();
    for screen in &screens {
        said.tell(client, screens.try_iter().last().unwrap_or(screen));
    }
}

/// Answers a command no heartbeat can answer: nothing plays.
pub fn acknowledge(client: &Client, answer: &Answer) {
    let Some(target) = client.target() else { return };
    let mut body = json!({"targetId": target, "cmdId": answer.id.id});
    if let Some(reason) = answer.refused {
        body["refused"] = reason.into();
    }
    match client.exchange(answer.id.turn, "POST", "/api/remote/ack", Some(&body)) {
        Ok((200..300, _)) => {}
        failed => eprintln!("remote command not answered: {:?}", failed.map(|(status, _)| status)),
    }
}

/// Runs for as long as the app does. `name` is what the other apps show for this device.
pub fn listen(client: &Arc<Client>, name: &RwLock<String>, state: impl Fn() -> BoxState, each: impl Fn(Event)) {
    let mut reporter = Reporter::new(state);
    let (mut registered, mut lost): ((u64, String), bool) = Default::default();
    loop {
        let started = Instant::now();
        let (target, account) = (client.target(), registered.0);
        let more = client.signed_in() && turn(client, name, &mut registered, &mut lost, &each);
        if client.signed_in() && client.target().is_some() {
            reporter.turn(client, target.is_none() || account != registered.0);
        }
        if !more {
            std::thread::sleep(POLL.saturating_sub(started.elapsed()));
        }
    }
}

/// Registers under its account and name, then asks once. `false` when the next request has to wait.
fn turn(client: &Arc<Client>, name: &RwLock<String>, registered: &mut (u64, String), lost: &mut bool, each: &impl Fn(Event)) -> bool {
    let account = client.turn();
    let mine = (account, name.read().map(|n| n.clone()).unwrap_or_default());
    if client.target().is_none() || *registered != mine {
        match register(client, &mine.1) {
            // Also the sign-in and the account change: what they left unsaid is read.
            Ok(()) => {
                *registered = mine;
                each(Event::QueueChanged);
            }
            Err(_) => *lost = true,
        }
    }
    let Some(target) = client.target() else { return false };
    // Not held after an outage: the first answer says the server is back.
    let held = if *lost { "" } else { HELD };
    let path = format!("/api/remote/commands?targetId={}{held}", encode(&target));
    let (asking, (out, answer)) = (client.clone(), channel());
    std::thread::spawn(move || out.send(asking.get_as::<Vec<Value>>(account, &path)));
    let answer = loop {
        match answer.recv_timeout(CHECK) {
            Ok(answer) => break answer,
            Err(RecvTimeoutError::Timeout) if client.turn() == account && client.signed_in() => {}
            // Another account or none: the request is left to end alone.
            Err(RecvTimeoutError::Timeout) => return true,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    };
    match answer {
        Ok(events) => {
            if std::mem::take(lost) {
                each(Event::Reachable);
            }
            events.iter().for_each(|event| read(client, account, event, each));
            return !events.is_empty();
        }
        // The server restarted, or the account changed.
        Err(Error::Status(404)) => client.set_target(None),
        Err(_) => *lost = true,
    }
    false
}

fn register(client: &Client, name: &str) -> crate::api::Result<()> {
    let body = json!({"deviceId": client.device_id(), "name": name, "formFactor": client.identity().form_factor, "actions": ACTIONS});
    let answer: Value = client.post("/api/remote/register", &body)?;
    client.set_target(answer["targetId"].as_str().map(Into::into));
    Ok(())
}

// The server drops late commands when it hands them out: a box without a clock battery cannot judge.
fn read(client: &Client, turn: u64, event: &Value, each: &impl Fn(Event)) {
    let text = |field: &str| event[field].as_str().unwrap_or_default().to_string();
    let id = || Asked { id: text("cmdId"), turn };
    match event["type"].as_str() {
        Some("session.superseded") => each(Event::Superseded(text("sessionId"))),
        Some("playlist.changed") => each(Event::QueueChanged),
        Some("remote.command") => match action(event) {
            Ok(action) => each(Event::Command { id: id(), action }),
            Err(reason) => acknowledge(client, &Answer { id: id(), refused: Some(reason) }),
        },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::api::tests::{change_account, cleanup, client, serve};

    #[test]
    fn commands_are_read_and_the_impossible_ones_refused() {
        let read = |json: Value| action(&json);
        let load = json!({"action": "load", "kind": "series", "mediaId": 5, "episodeId": 2, "mediaFileId": 9,
            "positionSeconds": 60, "paused": true, "trackId": "audio-1", "subtitleId": null});
        let wanted = Load { media: 5, episode: Some(2), file: Some(9), at: Some(60.0), paused: true, audio: Some(1), subtitle: Some(None) };
        assert_eq!(read(load), Ok(Action::Load(wanted)));
        assert_eq!(read(json!({"action": "load", "mediaId": 5})), Ok(Action::Load(Load { media: 5, ..Load::default() })));
        assert_eq!(read(json!({"action": "load", "mediaId": 5, "kind": "comic"})), Err("unsupported_load"));
        assert_eq!(read(json!({"action": "load", "mediaId": 5, "kind": "book"})), Err("bad_args"));
        let spoken = Listen { album: 5, items: vec![9], at: 30.0, spoken: true, ..Listen::default() };
        let load = json!({"action": "load", "mediaId": 5, "kind": "podcast", "itemId": 9, "positionSeconds": 30});
        assert_eq!(read(load), Ok(Action::Listen(spoken)));
        assert_eq!(read(json!({"action": "load"})), Err("bad_args"));
        assert_eq!(read(json!({"action": "seek"})), Err("bad_args"));
        assert_eq!(read(json!({"action": "quality", "qualityId": "auto"})), Ok(Action::Quality(None)));
        assert_eq!(read(json!({"action": "subtitle", "subtitleId": "ext-4"})), Ok(Action::Subtitle(Some("ext-4".into()))));
        assert_eq!(read(json!({"action": "shuffle"})), Err("unsupported_action"));
        let sing = json!({"action": "karaoke", "stage": true, "stemMode": "instrumental", "level": 0.5});
        let wanted = Action::Karaoke { stage: Some(true), mode: Some(Mode::Instrumental), level: Some(0.5), pitch: None };
        assert_eq!(read(sing), Ok(wanted));
        let higher = Action::Karaoke { stage: None, mode: None, level: None, pitch: Some(12) };
        assert_eq!(read(json!({"action": "karaoke", "pitch": 20})), Ok(higher));
    }

    #[test]
    fn music_comes_as_a_queue_a_track_or_an_album() {
        let read = |more: Value| {
            let mut load = json!({"action": "load", "kind": "album"});
            load.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            action(&load)
        };
        let queue = json!({"mediaId": 7, "itemId": 2, "queue": {"itemIds": [3, 2, 3], "index": 1}, "shuffle": true, "repeat": "all",
            "positionSeconds": 61.5, "paused": true});
        let wanted =
            Listen { album: 7, items: vec![3, 2, 3], index: 1, shuffled: true, repeat: Repeat::All, at: 61.5, paused: true, spoken: false };
        assert_eq!(read(queue), Ok(Action::Listen(wanted)));
        let track = Listen { album: 7, items: vec![2], ..Listen::default() };
        assert_eq!(read(json!({"mediaId": 7, "itemId": 2, "queue": {"itemIds": [], "index": 4}})), Ok(Action::Listen(track)));
        assert_eq!(read(json!({"mediaId": 7})), Ok(Action::Listen(Listen { album: 7, ..Listen::default() })));
        assert_eq!(read(json!({"mediaId": 7, "queue": {"itemIds": ["x"], "index": 0}})), Err("bad_args"));
        assert_eq!(read(json!({"itemId": 2})), Err("bad_args"));
    }

    #[test]
    fn a_server_that_comes_after_the_box_is_told_at_once() {
        let away = Arc::new(Mutex::new(true));
        let off = away.clone();
        let base = serve(move |target, _, _| match target {
            _ if *off.lock().unwrap() => (502, "{}".into()),
            "POST /api/remote/register" => (201, r#"{"targetId":"box"}"#.into()),
            _ => (200, "[]".into()),
        });
        let c = Arc::new(client("late-server", &base, Some(("a", "r"))));
        let (name, mut registered, mut lost) = (RwLock::new("Salon".to_string()), Default::default(), false);
        let events = Mutex::new(Vec::new());
        let each = |e| events.lock().unwrap().push(e);
        turn(&c, &name, &mut registered, &mut lost, &each);
        *away.lock().unwrap() = false;
        turn(&c, &name, &mut registered, &mut lost, &each);
        turn(&c, &name, &mut registered, &mut lost, &each);
        assert_eq!(*events.lock().unwrap(), [Event::QueueChanged, Event::Reachable]);
        cleanup(&c);
    }

    #[test]
    fn it_registers_again_when_forgotten_or_renamed_and_answers_what_it_refuses() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let forgotten = Arc::new(Mutex::new(false));
        let forget = forgotten.clone();
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            match target {
                "POST /api/remote/register" => (201, r#"{"targetId":"box#native"}"#.into()),
                "GET /api/remote/commands?targetId=box%23native&wait=15" if std::mem::take(&mut *forget.lock().unwrap()) => {
                    (404, "{}".into())
                }
                "GET /api/remote/commands?targetId=box%23native&wait=15" => (
                    200,
                    r#"[{"type":"remote.command","cmdId":"c1","action":"pause"},{"type":"new"},
                        {"type":"remote.command","cmdId":"c2","action":"watchParty"},
                        {"type":"session.superseded","sessionId":"s1"},
                        {"type":"playlist.changed","playlistId":9}]"#
                        .into(),
                ),
                _ => (204, String::new()),
            }
        });
        let c = Arc::new(client("remote", &base, Some(("a", "r"))));
        let count = |what: &str| log.lock().unwrap().iter().filter(|l| l.contains(what)).count();
        let (name, mut registered) = (RwLock::new("Salon".to_string()), Default::default());
        let events = Mutex::new(Vec::new());
        let each = |e| events.lock().unwrap().push(e);
        turn(&c, &name, &mut registered, &mut false, &each);
        let pause = Event::Command { id: Asked { id: "c1".into(), turn: c.turn() }, action: Action::Pause };
        assert_eq!(*events.lock().unwrap(), [Event::QueueChanged, pause, Event::Superseded("s1".into()), Event::QueueChanged]);
        assert_eq!(count(r#""cmdId":"c2","refused":"unsupported_action""#), 1);

        turn(&c, &name, &mut registered, &mut false, &each);
        assert_eq!(count("/register"), 1);
        *name.write().unwrap() = "Chambre".into();
        turn(&c, &name, &mut registered, &mut false, &each);
        assert_eq!((count("/register"), count("Chambre")), (2, 1));
        *forgotten.lock().unwrap() = true;
        turn(&c, &name, &mut registered, &mut false, &each);
        assert_eq!(c.target(), None);
        turn(&c, &name, &mut registered, &mut false, &each);
        assert_eq!((count("/register"), c.target().as_deref()), (3, Some("box#native")));
        cleanup(&c);
    }

    #[test]
    fn a_phone_presses_buttons_and_types() {
        assert_eq!(action(&json!({"action": "key", "key": "volume_up"})), Ok(Action::Key(Key::VolumeUp)));
        assert_eq!(action(&json!({"action": "key", "key": "power"})), Err("bad_args"));
        assert_eq!(action(&json!({"action": "key"})), Err("bad_args"));
        let long = format!("a\n\u{7}é{}", "b".repeat(600));
        let Ok(Action::Text { field, text, submit }) = action(&json!({"action": "text", "fieldId": "4-search", "text": long})) else {
            panic!("not read");
        };
        assert_eq!((field.as_str(), text.chars().count(), submit), ("4-search", TEXT, false));
        assert!(text.starts_with("aéb"));
        assert_eq!(action(&json!({"action": "text", "text": "x"})), Err("bad_args"));
        assert_eq!(action(&json!({"action": "text", "fieldId": "4-search"})), Err("bad_args"));
    }

    #[test]
    fn the_screen_is_said_once_then_on_change_and_an_older_server_is_left_alone() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let answer = Arc::new(Mutex::new((204, String::new())));
        let (seen, answers) = (log.clone(), answer.clone());
        let base = serve(move |target, _, body| {
            seen.lock().unwrap().push(format!("{target} {body}"));
            answers.lock().unwrap().clone()
        });
        let c = client("screen", &base, Some(("a", "r")));
        c.set_target(Some("box".into()));
        let count = || log.lock().unwrap().len();
        let screen = |active| ScreenState { active, field: Some(TypedField::new("1-password".into(), "password", true, "hunter2")) };
        let mut said = Said::default();
        said.tell(&c, screen(true));
        said.tell(&c, screen(true));
        assert_eq!(count(), 1);
        let sent = log.lock().unwrap()[0].clone();
        assert!(sent.starts_with("PUT /api/remote/screen ") && sent.contains(r#""text":null"#) && !sent.contains("hunter2"), "{sent}");
        *answer.lock().unwrap() = (404, r#"{"message":"remote.error_device_offline"}"#.into());
        said.tell(&c, screen(false));
        said.tell(&c, screen(false));
        assert_eq!(count(), 2);
        c.set_target(Some("box".into()));
        said.tell(&c, screen(false));
        assert_eq!(count(), 3, "again after a registration");
        *answer.lock().unwrap() = (404, r#"{"message":"Cannot PUT"}"#.into());
        said.tell(&c, screen(true));
        said.tell(&c, screen(false));
        assert_eq!(count(), 4);
        cleanup(&c);
    }

    type Shared<T> = Arc<Mutex<T>>;

    /// A server that holds `commands` for `hold`, then says what `then` holds; with what it was asked.
    fn holding(hold: Duration, then: &'static str) -> (String, Shared<Vec<String>>, Shared<u16>) {
        let (log, status) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(200)));
        let (seen, answers) = (log.clone(), status.clone());
        let base = serve(move |target, _, _| {
            seen.lock().unwrap().push(target.to_string());
            let status = *answers.lock().unwrap();
            match target {
                _ if status != 200 => (status, "{}".into()),
                "POST /api/remote/register" => (201, r#"{"targetId":"box"}"#.into()),
                t if t.starts_with("GET /api/remote/commands") => {
                    std::thread::sleep(if t.ends_with("&wait=15") { hold } else { Duration::ZERO });
                    (200, then.into())
                }
                _ => (204, String::new()),
            }
        });
        (base, log, status)
    }

    #[test]
    fn a_held_request_delivers_its_command_and_only_an_empty_one_waits() {
        const LOAD: &str = r#"[{"type":"remote.command","cmdId":"c1","action":"load","mediaId":5}]"#;
        let name = RwLock::new("Salon".to_string());
        for (then, at_once) in [(LOAD, true), ("[]", false)] {
            let (base, log, _) = holding(Duration::from_millis(600), then);
            let c = Arc::new(client("held", &base, Some(("a", "r"))));
            let events = Mutex::new(Vec::new());
            let each = |e| events.lock().unwrap().push(e);
            assert_eq!(turn(&c, &name, &mut Default::default(), &mut false, &each), at_once, "{then}");
            assert_eq!(log.lock().unwrap()[1], "GET /api/remote/commands?targetId=box&wait=15");
            assert_eq!(events.lock().unwrap().len(), 1 + usize::from(at_once), "a phone's command wakes through this");
            cleanup(&c);
        }
    }

    #[test]
    fn another_account_or_none_ends_the_wait_and_the_box_registers_again() {
        for sign_out in [false, true] {
            let (base, log, _) = holding(Duration::from_secs(10), "[]");
            let c = Arc::new(client("switched", &base, Some(("a", "r"))));
            let (name, mut registered) = (RwLock::new("Salon".to_string()), Default::default());
            let other = c.clone();
            let change = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                match sign_out {
                    true => other.sign_out(None).unwrap(),
                    false => change_account(&other),
                }
            });
            let started = Instant::now();
            assert!(turn(&c, &name, &mut registered, &mut false, &|_| {}));
            assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
            change.join().unwrap();
            if !sign_out {
                let again = c.clone();
                std::thread::spawn(move || turn(&again, &RwLock::new("Salon".to_string()), &mut registered, &mut false, &|_| {}));
                std::thread::sleep(Duration::from_millis(500));
                let registers = log.lock().unwrap().iter().filter(|t| t.ends_with("/register")).count();
                assert_eq!(registers, 2, "under the new account, before it asks");
                change_account(&c);
                std::thread::sleep(Duration::from_millis(500));
            }
            cleanup(&c);
        }
    }

    #[test]
    fn after_an_outage_the_first_request_is_not_held() {
        let (base, log, status) = holding(Duration::from_millis(300), "[]");
        let c = Arc::new(client("cut", &base, Some(("a", "r"))));
        let (name, mut registered, mut lost) = (RwLock::new("Salon".to_string()), Default::default(), false);
        let events = Mutex::new(Vec::new());
        let each = |e| events.lock().unwrap().push(e);
        turn(&c, &name, &mut registered, &mut lost, &each);
        *status.lock().unwrap() = 502;
        assert!(!turn(&c, &name, &mut registered, &mut lost, &each), "no tight loop on a dead line");
        assert!(*events.lock().unwrap() == [Event::QueueChanged] && lost, "nothing new to show");
        *status.lock().unwrap() = 200;
        turn(&c, &name, &mut registered, &mut lost, &each);
        assert_eq!(*events.lock().unwrap(), [Event::QueueChanged, Event::Reachable]);
        turn(&c, &name, &mut registered, &mut lost, &each);
        let log = log.lock().unwrap();
        let held: Vec<_> = log.iter().filter(|t| t.starts_with("GET")).map(|t| t.ends_with("&wait=15")).collect();
        assert_eq!(held, [true, true, false, true]);
        cleanup(&c);
    }

    #[test]
    fn a_command_is_answered_as_the_account_it_came_to_or_not_at_all() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let base = serve(move |target, auth, body| {
            seen.lock().unwrap().push(format!("{target} {auth} {body}"));
            (204, String::new())
        });
        let c = client("answer", &base, Some(("a", "r")));
        c.set_target(Some("box#native".into()));
        let answer = Answer { id: Asked { id: "c1".into(), turn: c.turn() }, refused: Some("cancelled") };
        acknowledge(&c, &answer);
        change_account(&c);
        acknowledge(&c, &answer);
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(log[0].starts_with("POST /api/remote/ack Bearer a ") && log[0].contains(r#""refused":"cancelled""#));
        cleanup(&c);
    }
}
