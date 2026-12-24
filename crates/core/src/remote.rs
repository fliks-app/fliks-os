//! Being driven from another Fliks app: this device registers as a target, then asks for its commands.

use std::sync::RwLock;
use std::time::Duration;

use serde_json::{Value, json};

use crate::api::{Client, Error, encode};

const POLL: Duration = Duration::from_secs(2);
const ACTIONS: [&str; 13] =
    ["load", "browse", "play", "pause", "playpause", "stop", "seek", "volume", "mute", "next", "audio", "subtitle", "quality"];

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Load(Load),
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
    /// Position in the file's audio list.
    Audio(usize),
    /// A [`crate::tracks::Subtitle::key`], or none.
    Subtitle(Option<String>),
    /// `None` lets the server decide.
    Quality(Option<String>),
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

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Command {
        id: String,
        action: Action,
    },
    /// Another device took this playback session over.
    Superseded(String),
    /// The server answers again after it could not be reached.
    Reachable,
}

/// What became of a command, for the app that sent it.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub id: String,
    pub refused: Option<&'static str>,
}

fn audio_index(v: &Value) -> Option<usize> {
    v["trackId"].as_str()?.strip_prefix("audio-")?.parse().ok()
}

fn subtitle(v: &Value) -> Option<String> {
    v["subtitleId"].as_str().map(Into::into)
}

/// The action of a command, or why it is refused.
fn action(v: &Value) -> Result<Action, &'static str> {
    const BAD: &str = "bad_args";
    let video = |field: &str| matches!(v[field].as_str(), None | Some("movie" | "series"));
    Ok(match v["action"].as_str().unwrap_or_default() {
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
        "audio" => Action::Audio(audio_index(v).ok_or("no_track")?),
        "subtitle" => Action::Subtitle(subtitle(v)),
        "quality" => Action::Quality(Some(v["qualityId"].as_str().ok_or(BAD)?).filter(|q| *q != "auto").map(Into::into)),
        _ => return Err("unsupported_action"),
    })
}

/// Answers a command no heartbeat can answer: nothing plays.
pub fn acknowledge(client: &Client, answer: &Answer) {
    let Some(target) = client.target() else { return };
    let mut body = json!({"targetId": target, "cmdId": answer.id});
    if let Some(reason) = answer.refused {
        body["refused"] = reason.into();
    }
    if let Err(e) = client.call("POST", "/api/remote/ack", &body) {
        eprintln!("remote command not answered: {e:?}");
    }
}

/// Runs for as long as the app does. `name` is what the other apps show for this device.
pub fn listen(client: &Client, name: &RwLock<String>, each: impl Fn(Event)) {
    let (mut registered, mut lost) = (String::new(), false);
    loop {
        if client.signed_in() {
            turn(client, name, &mut registered, &mut lost, &each);
        }
        std::thread::sleep(POLL);
    }
}

fn turn(client: &Client, name: &RwLock<String>, registered: &mut String, lost: &mut bool, each: &impl Fn(Event)) {
    let name = name.read().map(|n| n.clone()).unwrap_or_default();
    if (client.target().is_none() || *registered != name) && register(client, &name).is_ok() {
        *registered = name;
    }
    let Some(target) = client.target() else { return };
    match client.get::<Vec<Value>>(&format!("/api/remote/commands?targetId={}", encode(&target))) {
        Ok(events) => {
            if std::mem::take(lost) {
                each(Event::Reachable);
            }
            events.iter().for_each(|event| read(client, event, each));
        }
        // The server restarted, or the account changed.
        Err(Error::Status(404)) => client.set_target(None),
        Err(_) => *lost = true,
    }
}

fn register(client: &Client, name: &str) -> crate::api::Result<()> {
    let body = json!({"deviceId": client.device_id(), "name": name, "formFactor": "tv", "actions": ACTIONS});
    let answer: Value = client.post("/api/remote/register", &body)?;
    client.set_target(answer["targetId"].as_str().map(Into::into));
    Ok(())
}

// The server drops late commands when it hands them out: a box without a clock battery cannot judge.
fn read(client: &Client, event: &Value, each: &impl Fn(Event)) {
    let text = |field: &str| event[field].as_str().unwrap_or_default().to_string();
    match event["type"].as_str() {
        Some("session.superseded") => each(Event::Superseded(text("sessionId"))),
        Some("remote.command") => match action(event) {
            Ok(action) => each(Event::Command { id: text("cmdId"), action }),
            Err(reason) => acknowledge(client, &Answer { id: text("cmdId"), refused: Some(reason) }),
        },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::api::tests::{cleanup, client, serve};

    #[test]
    fn commands_are_read_and_the_impossible_ones_refused() {
        let read = |json: Value| action(&json);
        let load = json!({"action": "load", "kind": "series", "mediaId": 5, "episodeId": 2, "mediaFileId": 9,
            "positionSeconds": 60, "paused": true, "trackId": "audio-1", "subtitleId": null});
        let wanted = Load { media: 5, episode: Some(2), file: Some(9), at: Some(60.0), paused: true, audio: Some(1), subtitle: Some(None) };
        assert_eq!(read(load), Ok(Action::Load(wanted)));
        assert_eq!(read(json!({"action": "load", "mediaId": 5})), Ok(Action::Load(Load { media: 5, ..Load::default() })));
        assert_eq!(read(json!({"action": "load", "mediaId": 5, "kind": "album"})), Err("unsupported_load"));
        assert_eq!(read(json!({"action": "load"})), Err("bad_args"));
        assert_eq!(read(json!({"action": "seek"})), Err("bad_args"));
        assert_eq!(read(json!({"action": "quality", "qualityId": "auto"})), Ok(Action::Quality(None)));
        assert_eq!(read(json!({"action": "subtitle", "subtitleId": "ext-4"})), Ok(Action::Subtitle(Some("ext-4".into()))));
        assert_eq!(read(json!({"action": "shuffle"})), Err("unsupported_action"));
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
                "GET /api/remote/commands?targetId=box%23native" if std::mem::take(&mut *forget.lock().unwrap()) => (404, "{}".into()),
                "GET /api/remote/commands?targetId=box%23native" => (
                    200,
                    r#"[{"type":"remote.command","cmdId":"c1","action":"pause"},{"type":"new"},
                        {"type":"remote.command","cmdId":"c2","action":"karaoke"},
                        {"type":"session.superseded","sessionId":"s1"}]"#
                        .into(),
                ),
                _ => (204, String::new()),
            }
        });
        let c = client("remote", &base, Some(("a", "r")));
        let count = |what: &str| log.lock().unwrap().iter().filter(|l| l.contains(what)).count();
        let (name, mut registered) = (RwLock::new("Salon".to_string()), String::new());
        let events = Mutex::new(Vec::new());
        let each = |e| events.lock().unwrap().push(e);
        turn(&c, &name, &mut registered, &mut false, &each);
        let pause = Event::Command { id: "c1".into(), action: Action::Pause };
        assert_eq!(*events.lock().unwrap(), [pause, Event::Superseded("s1".into())]);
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
}
