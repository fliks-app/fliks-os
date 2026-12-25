use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::api::tests::{change_account, cleanup, client, serve};
use crate::tracks::{AudioMode, SubtitleMode};

const MEDIA: &str = r#"{"id":5,"originalLanguage":"en","files":[
    {"id":9,"episodeId":null,"streamInfo":{"audio":[{"language":"eng","isDefault":true},{"language":"fre"}],"subtitles":[]}},
    {"id":11,"episodeId":2},{"id":12,"episodeId":3}],
    "seasons":[{"seasonNumber":1,"episodes":[{"id":3,"episodeNumber":2,"title":"Two"},{"id":2,"episodeNumber":1}]}]}"#;
const SUBS: &str = r#"[{"id":40,"mediaFileId":9,"language":"fre","codec":"hdmv_pgs_subtitle","streamIndex":3,"burnIn":true},
    {"id":41,"mediaFileId":9,"language":"fre","codec":"subrip","relativePath":"a.srt"},
    {"id":42,"mediaFileId":9,"language":"ger","codec":"hdmv_pgs_subtitle","streamIndex":4}]"#;

/// What the fake server answers, changed by the tests while it runs.
#[derive(Default)]
struct Server {
    log: Mutex<Vec<(String, String)>>,
    lost: AtomicBool,
    superseded: AtomicBool,
    transcode: AtomicBool,
    /// No conversion to a chosen quality, as with every conversion slot taken.
    busy: AtomicBool,
    refuse: Mutex<Option<(u16, &'static str)>>,
    /// The server cannot burn the subtitle in.
    no_burn: AtomicBool,
    signed_out: AtomicBool,
    /// The state and token routes answer as a server that is away.
    away: AtomicBool,
    /// The resume place is not answered in time.
    slow: AtomicBool,
    /// The film has a second file, 10, and this is what the state route says of it.
    versions: Mutex<Option<&'static str>>,
    /// What the next heartbeats are answered, before the usual.
    proxy: Mutex<Vec<u16>>,
}

impl Server {
    fn count(&self, prefix: &str) -> usize {
        self.log.lock().unwrap().iter().filter(|(t, _)| t.starts_with(prefix)).count()
    }

    fn last(&self, prefix: &str) -> (String, String) {
        self.log.lock().unwrap().iter().rev().find(|(t, _)| t.starts_with(prefix)).cloned().unwrap()
    }

    fn beats(&self) -> usize {
        self.count("PUT /api/playback/media/5/state")
    }

    fn beat(&self) -> Value {
        serde_json::from_str(&self.last("PUT ").1).unwrap()
    }
}

fn server(name: &str) -> (Arc<Server>, Arc<Client>) {
    let server = Arc::new(Server::default());
    let state = server.clone();
    let base = serve(move |target, _, body| {
        state.log.lock().unwrap().push((target.into(), body.into()));
        if target == "GET /api/auth/branding" {
            return (200, crate::api::tests::BRANDING.into());
        }
        if state.signed_out.load(Ordering::SeqCst) {
            return (401, "{}".into());
        }
        let path = target.split_once(' ').unwrap().1.split('?').next().unwrap();
        match path {
            "/api/media/5" if state.versions.lock().unwrap().is_some() => {
                (200, MEDIA.replacen("\"files\":[", "\"files\":[{\"id\":10,\"episodeId\":null},", 1))
            }
            "/api/media/5" => (200, MEDIA.into()),
            "/api/media/5/subtitles" => (200, SUBS.into()),
            "/api/auth/stream-token" if state.away.load(Ordering::SeqCst) => (502, "{}".into()),
            "/api/auth/stream-token" => (201, r#"{"streamToken":"st","expiresAt":1}"#.into()),
            "/api/playback/media/5/state" if !state.proxy.lock().unwrap().is_empty() => {
                (state.proxy.lock().unwrap().remove(0), "<html>off</html>".into())
            }
            "/api/playback/media/5/state" if state.away.load(Ordering::SeqCst) => (502, "{}".into()),
            "/api/playback/media/5/state" if target.starts_with("GET ") && state.slow.load(Ordering::SeqCst) => {
                std::thread::sleep(Duration::from_secs(5));
                (200, String::new())
            }
            "/api/playback/media/5/state" if target.starts_with("GET ") => {
                (200, state.versions.lock().unwrap().unwrap_or(r#"{"positionSeconds":125.4,"completed":false}"#).into())
            }
            "/api/playback/media/5/state" => {
                let lost = state.lost.swap(false, Ordering::SeqCst);
                let superseded = state.superseded.load(Ordering::SeqCst);
                match (lost, superseded) {
                    (true, _) => (200, r#"{"sessionLost":true}"#.into()),
                    (_, true) => (200, r#"{"superseded":true}"#.into()),
                    _ => (200, String::new()),
                }
            }
            p if p.ends_with("/playback-info") => {
                if let Some((status, body)) = *state.refuse.lock().unwrap() {
                    return (status, body.into());
                }
                if state.busy.load(Ordering::SeqCst) && target.contains("startQuality") {
                    return (409, r#"{"code":"transcode_user_at_capacity"}"#.into());
                }
                let n = state.count("POST /api/stream/");
                let file = p.split('/').nth(3).unwrap();
                let transcode = state.transcode.load(Ordering::SeqCst) || target.contains("burnInSubtitleId");
                let (method, url) = match transcode {
                    true => ("Transcode", format!("/api/stream/{file}/master.m3u8?sid=s{n}&remux=1")),
                    false => ("DirectPlay", format!("/api/stream/{file}?sid=s{n}")),
                };
                let mut answer = json!({"sessionId": format!("s{n}"), "playMethod": method, "playUrl": url,
                    "startAtSeconds": 125.4, "durationSeconds": 600.0, "quality": "original", "surprise": [], "mediaFileId": 9,
                    "markers": {"intro": {"startSeconds": 10, "endSeconds": 70}},
                    "chapters": [{"startSeconds": 0, "endSeconds": 70, "title": "One"}, {"startSeconds": 70, "endSeconds": 600}]});
                if state.no_burn.load(Ordering::SeqCst) && target.contains("burnInSubtitleId") {
                    answer["burnInDropped"] = 40.into();
                }
                (201, answer.to_string())
            }
            _ => (204, String::new()),
        }
    });
    let signed = client(name, &base, Some(("a", "r")));
    (server, Arc::new(signed))
}

fn caps() -> DeviceCaps {
    DeviceCaps { name: "Box".into(), hdr10: true, h264_4k: false, hevc: true, max_bitrate: 0 }
}

fn film() -> Request {
    Request { media_id: 5, ..Default::default() }
}

fn machine(client: &Arc<Client>, request: Request) -> (Machine, Receiver<Update>) {
    let (out, updates) = channel();
    let mut machine = Machine::new(client.clone(), caps(), request, out);
    machine.start();
    (machine, updates)
}

fn opened(updates: &Receiver<Update>) -> Box<Opened> {
    match std::iter::from_fn(|| updates.try_recv().ok()).find(|u| !matches!(u, Update::Reopening | Update::Reconnecting)) {
        Some(Update::Open(opened)) => opened,
        _ => panic!("no load"),
    }
}

fn failure(updates: &Receiver<Update>) -> PlaybackError {
    let failed = std::iter::from_fn(|| updates.try_recv().ok()).find_map(|u| match u {
        Update::Failed(e) => Some(e),
        _ => None,
    });
    failed.expect("no failure")
}

/// A position of the current load, taken and read at `t`.
fn report(m: &mut Machine, seconds: f64, paused: bool, t: Instant) {
    m.handle(position(m.load, seconds, paused, t), t);
}

fn position(load: u64, seconds: f64, paused: bool, at: Instant) -> Command {
    Command::Position { load, position: Position { seconds, duration: 600.0, paused }, at }
}

fn player_failed(m: &mut Machine, t: Instant) {
    m.handle(Command::PlayerFailed { load: m.load }, t);
}

#[test]
fn it_opens_where_the_server_says_and_beats_on_time_and_on_changes() {
    let (server, client) = server("beats");
    let (mut m, updates) = machine(&client, film());
    let load = opened(&updates).load;
    assert_eq!(load.start, 115.4, "10 s before the kept place");
    assert!(load.url.ends_with("/api/stream/9?token=st&sid=s1"), "direct url");
    let info = server.last("POST /api/stream/9/playback-info").0;
    assert!(info.contains("&startAt=115&") && info.contains("audioStreamIndex=0"), "one conversion");

    let t = Instant::now();
    let secs = |s| t + Duration::from_secs(s);
    m.tick(secs(60));
    assert_eq!(server.beats(), 0, "nothing is written before the player is ready");
    report(&mut m, 125.4, false, secs(0));
    assert_eq!(server.beats(), 1);
    for s in 1..10 {
        report(&mut m, 125.4 + s as f64, false, secs(s));
        m.tick(secs(s));
    }
    assert_eq!(server.beats(), 1);
    assert_eq!(m.deadline(), Some(secs(10)));
    m.tick(secs(10));
    assert_eq!(server.beats(), 2);
    report(&mut m, 135.4, true, secs(11));
    assert_eq!((server.beats(), server.beat()["state"].clone()), (3, json!("paused")));
    report(&mut m, 400.0, true, secs(12));
    assert_eq!(server.beats(), 4, "a seek");
    let beat = server.beat();
    assert_eq!(beat["positionSeconds"], 400.0);
    assert_eq!((beat["sessionId"].clone(), beat["mediaFileId"].clone()), (json!("s1"), json!(9)));

    m.finish();
    m.finish();
    assert_eq!(server.beats(), 5);
    assert_eq!(server.count("DELETE /api/stream/sessions/s1"), 1);
    cleanup(&client);
}

#[test]
fn start_over_is_sent_and_a_session_never_watched_writes_nothing() {
    let (server, client) = server("over");
    let (mut m, updates) = machine(&client, Request { start_at: Some(0.0), ..film() });
    assert_eq!(opened(&updates).load.start, 0.0);
    assert!(server.last("POST /api/stream/9/playback-info").0.contains("&startAt=0&"));
    m.finish();
    assert_eq!((server.beats(), server.count("DELETE ")), (0, 1));
    cleanup(&client);
}

#[test]
fn a_lost_session_is_reopened_at_the_position_a_bounded_number_of_times() {
    let (server, client) = server("recovery");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    server.lost.store(true, Ordering::SeqCst);
    report(&mut m, 300.0, false, t);
    assert_eq!(opened(&updates).load.start, 300.0);
    assert!(server.last("POST /api/stream/9/playback-info").0.contains("&startAt=300&"));
    assert_eq!(server.count("DELETE /api/stream/sessions/s1"), 1);

    // Playing past the start gives the attempts back.
    report(&mut m, 306.0, false, t);
    assert_eq!(m.attempts, 0);
    for _ in 0..ATTEMPTS {
        player_failed(&mut m, t);
        opened(&updates);
    }
    player_failed(&mut m, t);
    assert_eq!(failure(&updates), PlaybackError::Lost);
    assert!(m.done);
    m.finish();
    assert_eq!(server.count("POST /api/stream/"), server.count("DELETE /api/stream/sessions/"));
    cleanup(&client);
}

#[test]
fn another_tv_opens_the_film_again_as_the_viewer_had_it() {
    let (server, client) = server("caps");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    m.handle(Command::Quality(Some("720p".into())), t);
    opened(&updates);
    let asked = server.count("POST /api/stream/");
    m.handle(Command::Caps { caps: caps(), position: None }, t);
    assert_eq!(server.count("POST /api/stream/"), asked, "the same TV");

    let position = Some(Position { seconds: 420.0, duration: 600.0, paused: true });
    m.handle(Command::Caps { caps: DeviceCaps { hdr10: false, ..caps() }, position }, t);
    let load = opened(&updates).load;
    assert!(load.start == 420.0 && load.paused);
    let (path, body) = server.last("POST /api/stream/9/playback-info");
    assert!(path.contains("&startAt=420&") && path.contains("&startQuality=720p"), "{path}");
    assert!(body.contains("\"supportsHdr\":false"), "{body}");
    cleanup(&client);
}

#[test]
fn a_passing_failure_waits_before_the_next_try() {
    let (server, client) = server("backoff");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    *server.refuse.lock().unwrap() = Some((503, "{}"));
    player_failed(&mut m, t);
    assert_eq!(m.deadline(), Some(t + BACKOFF));
    m.tick(t + Duration::from_secs(1));
    assert_eq!(server.count("POST /api/stream/"), 2);
    m.tick(t + BACKOFF);
    assert_eq!(m.deadline(), Some(t + BACKOFF + BACKOFF * 2));
    *server.refuse.lock().unwrap() = None;
    m.tick(t + Duration::from_secs(20));
    assert_eq!(opened(&updates).load.start, 115.4);
    cleanup(&client);
}

#[test]
fn every_refusal_has_its_error() {
    let (server, client) = server("errors");
    let capacity = r#"{"code":"transcode_user_at_capacity","limit":1,"sessions":[{"sid":"x","device":"TV","title":null}]}"#;
    let busy = Busy { sid: "x".into(), device: "TV".into(), title: None };
    let cases = [
        ((404, "{}"), PlaybackError::FileMissing),
        ((422, "{}"), PlaybackError::Unplayable),
        ((409, capacity), PlaybackError::Capacity { transcode: true, limit: 1, sessions: vec![busy] }),
        (
            (409, r#"{"code":"stream_user_at_capacity","limit":2}"#),
            PlaybackError::Capacity { transcode: false, limit: 2, sessions: vec![] },
        ),
        ((409, r#"{"code":"video_conversion_off"}"#), PlaybackError::ConversionOff),
        ((503, r#"{"code":"playback_node_unavailable"}"#), PlaybackError::NoNode),
        ((503, "{}"), PlaybackError::Unavailable),
        ((410, "gone"), PlaybackError::Server(410)),
    ];
    for (answer, error) in cases {
        *server.refuse.lock().unwrap() = Some(answer);
        let (_, updates) = machine(&client, film());
        assert_eq!(failure(&updates), error);
    }
    let (_, updates) = machine(&client, Request { episode_id: Some(99), ..film() });
    assert_eq!(failure(&updates), PlaybackError::FileMissing);
    server.signed_out.store(true, Ordering::SeqCst);
    let (_, updates) = machine(&client, film());
    assert_eq!(failure(&updates), PlaybackError::SignedOut);
    // Nobody joins the thread asking the resume place, and on a 401 it locks a file beside the session.
    let until = Instant::now() + Duration::from_secs(30);
    while Arc::strong_count(&client) > 1 {
        assert!(Instant::now() < until, "a thread keeps the client");
        std::thread::sleep(Duration::from_millis(1));
    }
    cleanup(&client);

    let away = Arc::new(crate::api::tests::client("offline", "http://127.0.0.1:1", Some(("a", "r"))));
    let (_, updates) = machine(&away, film());
    assert_eq!(failure(&updates), PlaybackError::Offline);
    cleanup(&away);
}

#[test]
fn another_device_taking_over_ends_it() {
    let (server, client) = server("superseded");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    server.superseded.store(true, Ordering::SeqCst);
    report(&mut m, 130.0, false, Instant::now());
    assert!(matches!(updates.try_recv(), Ok(Update::Superseded)));
    m.finish();
    assert_eq!((server.beats(), server.count("DELETE ")), (1, 1));
    cleanup(&client);
}

#[test]
fn a_subtitle_the_player_cannot_get_is_burned_in() {
    let (server, client) = server("burn");
    server.transcode.store(true, Ordering::SeqCst);
    let saved = Some("fr:embedded:image".to_string());
    let (mut m, updates) = machine(&client, Request { saved_subtitle: saved, ..film() });
    let first = opened(&updates);
    assert!(server.last("POST /api/stream/9/playback-info").0.contains("burnInSubtitleId=40"));
    assert!(first.subtitle.is_none(), "it is in the picture");
    assert!(first.load.url.contains("/master.m3u8?token=st&sid=s2&remux=1&startAt=115&device=desktop"));
    assert_eq!(server.count("DELETE /api/stream/sessions/s1"), 1);

    server.transcode.store(false, Ordering::SeqCst);
    m.handle(Command::Subtitle(Some(1)), Instant::now());
    let second = opened(&updates);
    assert!(second.info.direct_play);
    let sidecar = "/api/stream/9/subtitles/41/download?token=st&sid=s3";
    assert!(matches!(&second.subtitle, Some(SubtitleSource::Url(u)) if u.ends_with(sidecar)));
    // In direct play the same bitmap is mpv's to draw.
    m.handle(Command::Subtitle(Some(0)), Instant::now());
    let next = std::iter::from_fn(|| updates.try_recv().ok()).find(|u| !matches!(u, Update::Reopening | Update::Reconnecting));
    assert!(matches!(next, Some(Update::Subtitle(Some(SubtitleSource::Embedded(3)), Some(0)))));
    cleanup(&client);
}

#[test]
fn a_picture_picked_by_default_never_asks_for_a_conversion_and_comes_back() {
    let (server, client) = server("picture");
    server.transcode.store(true, Ordering::SeqCst);
    let prefs = Prefs { subtitle_mode: SubtitleMode::Always, subtitle_language: Some("de".into()), ..Default::default() };
    let (mut m, updates) = machine(&client, Request { prefs, ..film() });
    let converted = opened(&updates);
    assert_eq!((converted.info.subtitle_index, converted.subtitle.is_none()), (None, true));
    assert!(!server.last("POST /api/stream/9/playback-info").0.contains("burnInSubtitleId"));

    server.transcode.store(false, Ordering::SeqCst);
    m.handle(Command::Quality(Some("720p".into())), Instant::now());
    assert!(matches!(opened(&updates).subtitle, Some(SubtitleSource::Embedded(4))));
    cleanup(&client);
}

#[test]
fn a_picture_picked_by_hand_is_burned_into_a_converted_film() {
    let (server, client) = server("by-hand");
    server.transcode.store(true, Ordering::SeqCst);
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    m.handle(Command::Subtitle(Some(0)), Instant::now());
    assert_eq!(opened(&updates).info.subtitle_index, Some(0));
    assert!(server.last("POST /api/stream/9/playback-info").0.contains("burnInSubtitleId=40"));
    cleanup(&client);
}

#[test]
fn the_subtitles_follow_the_sound_unless_picked_by_hand() {
    let (_server, client) = server("sound-habits");
    let prefs = Prefs { subtitle_language: Some("fr".into()), ..Default::default() };
    let (mut m, updates) = machine(&client, Request { prefs, audio: Some(1), ..film() });
    assert_eq!(opened(&updates).info.subtitle_index, None, "French sound needs none");
    let shown = |m: &mut Machine, command| {
        m.handle(command, Instant::now());
        std::iter::from_fn(|| updates.try_recv().ok()).find_map(|u| match u {
            Update::Subtitle(_, index) => Some(index),
            _ => None,
        })
    };
    assert_eq!(shown(&mut m, Command::Audio(0)), Some(Some(1)), "the original sound");
    assert_eq!(shown(&mut m, Command::Audio(1)), Some(None));
    assert_eq!(shown(&mut m, Command::Subtitle(None)), Some(None));
    assert_eq!(shown(&mut m, Command::Audio(0)), None, "off by hand stays off");
    cleanup(&client);
}

#[test]
fn a_change_of_sound_does_not_retry_a_burn_in_that_failed() {
    let (server, client) = server("no-burn");
    server.transcode.store(true, Ordering::SeqCst);
    server.no_burn.store(true, Ordering::SeqCst);
    let saved = Some("fr:embedded:image".to_string());
    let (mut m, updates) = machine(&client, Request { saved_subtitle: saved, ..film() });
    assert_eq!(opened(&updates).info.subtitle_index, None);
    let asked = server.count("POST /api/stream/");
    m.handle(Command::Audio(1), Instant::now());
    assert!(updates.try_recv().is_err());
    assert_eq!(server.count("POST /api/stream/"), asked);
    cleanup(&client);
}

#[test]
fn a_quality_the_server_cannot_convert_to_gives_way_to_the_file() {
    let (server, client) = server("busy");
    server.busy.store(true, Ordering::SeqCst);
    let (_m, updates) = machine(&client, Request { quality: Some("720p".into()), ..film() });
    let first = opened(&updates);
    assert!(first.info.direct_play && first.info.quality_refused);
    cleanup(&client);
}

#[test]
fn a_conversion_that_never_shows_gives_way_on_its_second_failure() {
    let (server, client) = server("crashing");
    let (mut m, updates) = machine(&client, Request { quality: Some("720p".into()), ..film() });
    opened(&updates);
    let asked = || server.last("POST /api/stream/9/playback-info").0.contains("startQuality");
    player_failed(&mut m, Instant::now());
    opened(&updates);
    assert!(asked() && !m.info.quality_refused);
    player_failed(&mut m, Instant::now());
    opened(&updates);
    assert!(!asked() && m.info.quality_refused);
    cleanup(&client);
}

#[test]
fn a_quality_that_has_shown_a_picture_is_kept() {
    let (server, client) = server("weak-wifi");
    let (mut m, updates) = machine(&client, Request { quality: Some("720p".into()), ..film() });
    opened(&updates);
    report(&mut m, 126.0, false, Instant::now());
    for _ in 0..ATTEMPTS {
        player_failed(&mut m, Instant::now());
        opened(&updates);
    }
    player_failed(&mut m, Instant::now());
    assert_eq!(failure(&updates), PlaybackError::Lost);
    assert!(!m.info.quality_refused);
    assert!(server.last("POST /api/stream/9/playback-info").0.contains("startQuality"));
    cleanup(&client);
}

#[test]
fn an_episode_knows_the_next_one() {
    let (_, client) = server("next");
    let (m, _updates) = machine(&client, Request { episode_id: Some(2), ..film() });
    assert_eq!(m.info.next.as_ref().map(|n| (n.episode_id, n.episode_number)), Some((3, 2)));
    assert_eq!(m.info.markers.intro, Some(Marker { start_seconds: 10.0, end_seconds: 70.0 }));
    let (m, _updates) = machine(&client, Request { episode_id: Some(3), ..film() });
    assert_eq!(m.info.next, None);
    cleanup(&client);
}

#[derive(Default)]
struct FakePlayer {
    events: std::collections::VecDeque<PlayerEvent>,
    calls: Vec<String>,
    position: Position,
    seeking: bool,
    subtitle: Option<SubtitleSource>,
}

impl Player for FakePlayer {
    fn load(&mut self, load: &Load) {
        self.position = Position { seconds: load.start, duration: 600.0, paused: load.paused };
        self.calls.push("load".into());
        self.events.push_back(PlayerEvent::Ready);
    }
    fn line_up(&mut self, _: Option<&Load>) {}
    fn set_paused(&mut self, paused: bool) {
        self.position.paused = paused;
    }
    fn seek(&mut self, seconds: f64) {
        self.position.seconds = seconds;
    }
    fn stop(&mut self) {
        self.calls.push("stop".into());
    }
    fn set_audio(&mut self, index: usize) {
        self.calls.push(format!("audio {index}"));
    }
    fn set_subtitle(&mut self, source: Option<&SubtitleSource>, _plain: bool) {
        self.subtitle = source.cloned();
        self.calls.push(format!("subtitle {}", source.is_some()));
    }
    fn position(&self) -> Position {
        self.position
    }
    fn seeking(&self) -> bool {
        self.seeking
    }
    fn poll(&mut self) -> Option<PlayerEvent> {
        self.events.pop_front()
    }
}

/// Runs the UI loop until `done`, without ever sleeping long.
fn drive(playback: &mut Playback, player: &mut FakePlayer, mut done: impl FnMut(&[Notice]) -> bool) {
    let limit = Instant::now() + Duration::from_secs(10);
    while !done(&playback.sync(player)) {
        assert!(Instant::now() < limit, "stuck");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_handle_drives_a_player_and_releases_on_drop() {
    let (server, client) = server("handle");
    let mut prefs = Prefs { audio: AudioMode::Language("fr".into()), ..Default::default() };
    prefs.subtitle_mode = SubtitleMode::Always;
    prefs.subtitle_language = Some("fr".into());
    let mut playback = Playback::start(client.clone(), caps(), Request { prefs, ..film() });
    let mut player = FakePlayer::default();
    drive(&mut playback, &mut player, |_| server.beats() == 1);
    assert_eq!(player.calls, ["load", "audio 1", "subtitle true"]);
    player.set_paused(true);
    drive(&mut playback, &mut player, |_| server.beats() == 2);
    player.events.push_back(PlayerEvent::Ended);
    drive(&mut playback, &mut player, |n| n.iter().any(|n| matches!(n, Notice::Ended)));
    drive(&mut playback, &mut player, |_| server.beats() == 3);
    assert_eq!(server.beat()["positionSeconds"], 600.0);
    playback.shutdown();
    assert_eq!(server.count("DELETE /api/stream/sessions/s1"), 1);

    // Dropped before the server answered: the session it opens is still released.
    drop(Playback::start(client.clone(), caps(), film()));
    let limit = Instant::now() + Duration::from_secs(10);
    while server.count("DELETE ") < 2 {
        assert!(Instant::now() < limit, "leaked");
        std::thread::sleep(Duration::from_millis(5));
    }
    cleanup(&client);
}

#[test]
fn a_backlog_after_a_slow_request_is_not_a_seek() {
    let (server, client) = server("backlog");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    let ms = |n| t + Duration::from_millis(n);
    report(&mut m, 125.4, false, t);
    // The beat above took 8 s: these positions waited in the channel.
    let late = ms(8000);
    for n in 1..=32 {
        m.handle(position(m.load, 125.4 + n as f64 * 0.25, false, ms(n * 250)), late);
    }
    m.tick(late);
    assert_eq!(server.beats(), 1);
    m.handle(position(m.load, 300.0, false, ms(8250)), late);
    assert_eq!(server.beats(), 2);
    cleanup(&client);
}

#[test]
fn what_the_player_says_about_a_replaced_load_is_ignored() {
    let (server, client) = server("stale");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    report(&mut m, 200.0, false, t);
    let old = m.load;
    m.handle(Command::Quality(Some("720p".into())), t);
    assert_eq!(opened(&updates).number, old + 1);
    let asked = (server.count("POST /api/stream/"), server.beats());

    m.handle(Command::PlayerFailed { load: old }, t);
    assert_eq!((server.count("POST /api/stream/"), m.attempts), (asked.0, 0), "no second recovery");
    m.handle(Command::Ended { load: old }, t);
    assert_eq!(server.beats(), asked.1, "not completed");
    m.handle(position(old, 550.0, false, t), t);
    assert_eq!((server.beats(), m.position.seconds), (asked.1, 200.0));
    cleanup(&client);
}

#[test]
fn a_converted_track_keeps_the_address_the_server_gives() {
    let (server, client) = server("converted");
    server.transcode.store(true, Ordering::SeqCst);
    let track = Some(Track { item_id: 77, level: -3.0 });
    let (_m, updates) = machine(&client, Request { track, start_at: Some(0.0), ..film() });
    let load = opened(&updates).load;
    assert!(load.url.ends_with("/master.m3u8?token=st&sid=s0"), "nothing a film adds");
    assert_eq!((load.start, load.music), (0.0, Some(-3.0)));
    assert_eq!(server.last("POST /api/auth/stream-token").1, r#"{"mediaFileId":9}"#);
    assert_eq!((server.count("POST /api/items/77/"), server.count("GET ")), (1, 0));
    cleanup(&client);
}

/// A handle with no worker: the test plays its part.
fn detached() -> (Playback, Receiver<Command>, Sender<Update>) {
    let (commands, inbox) = channel();
    let (out, updates) = channel();
    let worker = std::thread::spawn(|| {});
    let info = Info::default();
    let playback = Playback {
        commands,
        updates,
        worker,
        info,
        subtitle: None,
        sources: Vec::new(),
        prefs: Prefs::default(),
        ready: false,
        paused: None,
        number: 0,
        stale: false,
        sent: None,
        seek_to: None,
        unanswered: false,
    };
    (playback, inbox, out)
}

#[test]
fn positions_are_sent_on_changes_and_events_of_a_released_load_are_dropped() {
    let (mut playback, inbox, out) = detached();
    let mut player = FakePlayer::default();
    player.events.push_back(PlayerEvent::Ready);
    let sent = || inbox.try_iter().count();
    let start = Instant::now();
    for _ in 0..100 {
        playback.sync(&mut player);
    }
    let steady = sent();
    assert!(steady >= 1 && steady as u128 <= 1 + start.elapsed().as_millis() / REPORT.as_millis());
    player.set_paused(true);
    playback.sync(&mut player);
    assert_eq!(sent(), 1);
    player.seek(90.0);
    playback.sync(&mut player);
    assert_eq!(sent(), 1);

    out.send(Update::Reopening).unwrap();
    player.events.extend([PlayerEvent::Ended, PlayerEvent::Failed]);
    assert!(playback.sync(&mut player).is_empty());
    assert_eq!(sent(), 0);
}

#[test]
fn a_file_the_device_cannot_show_is_told_to_the_session() {
    let (mut playback, inbox, _out) = detached();
    let mut player = FakePlayer::default();
    player.events.push_back(PlayerEvent::Unplayable);
    playback.sync(&mut player);
    assert!(inbox.try_iter().any(|c| matches!(c, Command::Unplayable { .. })));
}

#[test]
fn a_track_picked_while_the_session_reopens_is_kept() {
    let (mut playback, _inbox, out) = detached();
    let mut player = FakePlayer::default();
    let open = |number| {
        let info = Info { audio: vec![AudioTrack::default(); 2], audio_index: Some(0), ..Default::default() };
        let load = Load {
            url: String::new(),
            host: None,
            start: 0.0,
            paused: false,
            audio_language: None,
            music: None,
            direct: false,
            crop: None,
        };
        out.send(Update::Open(Box::new(Opened { number, info, load, subtitle: None, sources: Vec::new() }))).unwrap();
    };
    open(1);
    playback.sync(&mut player);
    out.send(Update::Reopening).unwrap();
    playback.sync(&mut player);
    playback.select_audio(&mut player, 1);
    player.calls.clear();
    open(2);
    playback.sync(&mut player);
    // `Ready` comes on the next turn.
    playback.sync(&mut player);
    assert_eq!(player.calls, ["load", "audio 1", "subtitle false"]);
    assert_eq!(playback.info().audio_index, Some(1));
}

#[test]
fn what_another_app_asks_for_is_opened_and_reported() {
    let (server, client) = server("asked");
    client.set_target(Some("box#native".into()));
    let asked = Request { file_id: Some(9), paused: true, audio: Some(1), subtitle: Some(Some("ext-41".into())), ..film() };
    let (mut m, updates) = machine(&client, asked);
    let first = opened(&updates);
    assert!(first.load.paused);
    assert_eq!((first.info.audio_index, first.info.subtitle_index), (Some(1), Some(1)));

    let t = Instant::now();
    let answer = |id: &str, refused| Some(remote::Answer { id: remote::Asked { id: id.into(), turn: 0 }, refused });
    m.handle(Command::Status(Status { volume: 40, muted: false, volume_fixed: false, answer: answer("c1", None) }), t);
    m.tick(t);
    assert_eq!(server.beats(), 0, "the player is not ready");
    report(&mut m, 125.4, true, t);
    let beat = server.beat();
    assert_eq!((beat["lastCmdId"].clone(), beat["volume"].clone(), beat["state"].clone()), (json!("c1"), json!(0.4), json!("paused")));
    assert_eq!((beat["subtitleId"].clone(), beat["hasNext"].clone()), (json!("ext-41"), json!(false)));
    assert_eq!(beat["qualities"][0]["id"], "auto");

    m.handle(Command::Subtitle(None), t);
    m.handle(Command::Status(Status { volume: 40, muted: true, volume_fixed: false, answer: answer("c2", Some("no_next")) }), t);
    m.tick(t);
    assert_eq!(server.beats(), 2, "both changes in one beat, at once");
    let beat = server.beat();
    assert!(beat["subtitleId"].is_null());
    assert_eq!((beat["muted"].clone(), beat["lastCmdRefused"].clone()), (json!(true), json!("no_next")));

    m.handle(Command::TakenOver("other".into()), t);
    assert!(!m.done);
    m.handle(Command::TakenOver("s1".into()), t);
    assert!(m.done && std::iter::from_fn(|| updates.try_recv().ok()).any(|u| matches!(u, Update::Superseded)));
    cleanup(&client);
}

#[test]
fn a_playback_never_goes_on_as_another_account() {
    let (server, client) = server("turn");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    report(&mut m, 125.4, false, t);
    let before = server.log.lock().unwrap().len();
    assert!(server.beats() > 0);
    change_account(&client);
    report(&mut m, 300.0, true, t + Duration::from_secs(60));
    m.tick(t + Duration::from_secs(61));
    m.release();
    assert_eq!(server.log.lock().unwrap().len(), before);
    cleanup(&client);
}

#[test]
fn a_server_that_stops_answering_is_told_until_it_answers_again() {
    let (server, client) = server("unanswered");
    let (mut machine, updates) = machine(&client, film());
    let told = || {
        let all = std::iter::from_fn(|| updates.try_recv().ok());
        all.filter_map(|u| if let Update::Unanswered(yes) = u { Some(yes) } else { None }).collect::<Vec<_>>()
    };
    let t = Instant::now();
    report(&mut machine, 130.0, false, t);
    assert!(told().is_empty());
    server.away.store(true, Ordering::SeqCst);
    machine.tick(t + BEAT);
    machine.tick(t + BEAT * 2);
    assert_eq!(told(), [true], "once, not at each missed beat");
    server.away.store(false, Ordering::SeqCst);
    machine.tick(t + BEAT * 3);
    assert_eq!(told(), [false]);
}

#[test]
fn a_film_paused_for_days_outlives_the_restarts_of_the_server() {
    let (server, client) = server("paused-days");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    report(&mut m, 125.4, true, t);
    for night in 1..=ATTEMPTS + 1 {
        server.lost.store(true, Ordering::SeqCst);
        m.tick(t + BEAT * 2 * night);
        opened(&updates);
        report(&mut m, 125.4, true, t + BEAT * 2 * night);
    }
    assert!(!m.done);
    cleanup(&client);
}

#[test]
fn an_outage_over_is_forgotten_after_a_change_of_quality() {
    let (server, client) = server("forgotten");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let t = Instant::now();
    report(&mut m, 300.0, false, t);
    *server.refuse.lock().unwrap() = Some((502, "{}"));
    player_failed(&mut m, t);
    *server.refuse.lock().unwrap() = None;
    m.handle(Command::Quality(Some("720p".into())), t);
    opened(&updates);
    report(&mut m, 300.0, false, t);
    *server.refuse.lock().unwrap() = Some((502, "{}"));
    player_failed(&mut m, t + OUTAGE * 2);
    assert!(!m.done, "a new outage is waited out");
    assert!(updates.try_iter().any(|u| matches!(u, Update::Reconnecting)));
    cleanup(&client);
}

#[test]
fn an_outage_is_waited_out_and_the_position_kept() {
    let (server, client) = server("outage");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    let mut t = Instant::now();
    report(&mut m, 300.0, false, t);
    *server.refuse.lock().unwrap() = Some((502, "{}"));
    player_failed(&mut m, t);
    for _ in 0..30 {
        t = m.deadline().expect("gave up");
        m.tick(t);
    }
    assert!(!m.done);
    *server.refuse.lock().unwrap() = None;
    m.tick(t + Duration::from_secs(10));
    let load = opened(&updates).load;
    assert_eq!((load.start, load.paused), (300.0, true), "paused after a long one");
    assert_eq!((m.down, m.waits), (None, 0));

    // Longer than that, it gives up; leaving still keeps the position.
    *server.refuse.lock().unwrap() = Some((502, "{}"));
    player_failed(&mut m, t);
    m.tick(t + OUTAGE);
    assert_eq!(failure(&updates), PlaybackError::Server(502));
    let beats = server.beats();
    m.finish();
    assert_eq!(server.beats(), beats + 1);
    assert_eq!((server.beat()["positionSeconds"].clone(), server.beat()["sessionId"].clone()), (json!(300.0), Value::Null));
    cleanup(&client);
}

#[test]
fn an_end_far_from_the_server_duration_is_a_broken_stream() {
    let (mut playback, inbox, out) = detached();
    let mut player = FakePlayer::default();
    let info = Info { duration: 600.0, ..Default::default() };
    let load =
        Load { url: String::new(), host: None, start: 100.0, paused: false, audio_language: None, music: None, direct: false, crop: None };
    out.send(Update::Open(Box::new(Opened { number: 1, info, load, subtitle: None, sources: Vec::new() }))).unwrap();
    playback.sync(&mut player);
    player.position.duration = 0.0;
    playback.sync(&mut player);
    player.events.push_back(PlayerEvent::Ended);
    assert!(playback.sync(&mut player).is_empty());
    assert!(inbox.try_iter().any(|c| matches!(c, Command::PlayerFailed { .. })));
}

#[test]
fn a_seek_made_while_the_session_reopens_is_kept() {
    let (mut playback, _inbox, out) = detached();
    let mut player = FakePlayer::default();
    let open = |number| {
        let load = Load {
            url: String::new(),
            host: None,
            start: 100.0,
            paused: false,
            audio_language: None,
            music: None,
            direct: false,
            crop: None,
        };
        out.send(Update::Open(Box::new(Opened { number, info: Info::default(), load, subtitle: None, sources: Vec::new() }))).unwrap();
    };
    open(1);
    playback.sync(&mut player);
    out.send(Update::Reopening).unwrap();
    playback.sync(&mut player);
    playback.seeked(200.0);
    open(2);
    playback.sync(&mut player);
    playback.sync(&mut player);
    assert_eq!(player.position.seconds, 200.0);
}

#[test]
fn a_pause_asked_while_the_session_reopens_holds_for_the_next_file() {
    let (mut playback, _inbox, out) = detached();
    let mut player = FakePlayer::default();
    let open = |number| {
        let load = Load {
            url: String::new(),
            host: None,
            start: 0.0,
            paused: false,
            audio_language: None,
            music: None,
            direct: false,
            crop: None,
        };
        out.send(Update::Open(Box::new(Opened { number, info: Info::default(), load, subtitle: None, sources: Vec::new() }))).unwrap();
    };
    open(1);
    playback.sync(&mut player);
    playback.sync(&mut player);
    out.send(Update::Reopening).unwrap();
    playback.sync(&mut player);
    playback.set_paused(&mut player, true);
    open(2);
    playback.sync(&mut player);
    assert!(player.position.paused, "the new load arrives paused");
}

#[test]
fn a_film_reopens_on_the_version_last_watched() {
    let (server, client) = server("watched-version");
    let watched = r#"{"positionSeconds":30,"completed":false,"mediaFileId":9}"#;
    // File 10 is the first of the list.
    let opens = |state: &'static str, request: Request| {
        *server.versions.lock().unwrap() = Some(state);
        let (_machine, updates) = machine(&client, request);
        opened(&updates).info.file_id
    };
    assert_eq!(opens(watched, film()), 9);
    assert_eq!(opens(watched, Request { file_id: Some(10), ..film() }), 10, "named wins");
    assert_eq!(opens(watched, Request { start_at: Some(0.0), ..film() }), 9, "from the beginning too");
    assert!(server.last("POST /api/stream/9/playback-info").0.contains("&startAt=0&"), "at the beginning");
    assert_eq!(opens(r#"{"positionSeconds":0,"completed":true,"mediaFileId":9}"#, film()), 10, "finished");
    assert_eq!(opens(r#"{"positionSeconds":30,"completed":false,"mediaFileId":99}"#, film()), 10, "gone");
    cleanup(&client);
}

#[test]
fn it_hands_over_the_chapters_and_the_versions() {
    let (_, client) = server("chapters");
    let (_machine, updates) = machine(&client, film());
    let info = opened(&updates).info;
    assert_eq!(
        info.chapters.iter().map(|c| (c.start_seconds, c.title.clone())).collect::<Vec<_>>(),
        [(0.0, Some("One".into())), (70.0, None)]
    );
    assert_eq!(info.versions, [Version { file_id: 9, label: "#9".into() }]);
    cleanup(&client);
}

#[test]
fn a_position_the_server_missed_is_sent_once_it_is_back() {
    let (server, client) = server("late");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, Instant::now());
    server.away.store(true, Ordering::SeqCst);
    m.finish();
    let missed = server.beats();
    server.away.store(false, Ordering::SeqCst);
    let limit = Instant::now() + Duration::from_secs(10);
    while server.beats() == missed || server.beat()["playedAt"].is_null() {
        assert!(Instant::now() < limit, "never sent");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(server.beat()["positionSeconds"], 200.0);
    cleanup(&client);
}

#[test]
fn a_position_a_proxy_refused_is_sent_until_the_server_has_it() {
    let (server, client) = server("late-proxy");
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, Instant::now());
    let before = server.beats();
    *server.proxy.lock().unwrap() = vec![530, 520, 429];
    m.finish();
    let limit = Instant::now() + Duration::from_secs(10);
    while server.beats() < before + 4 {
        assert!(Instant::now() < limit, "given up after {} tries", server.beats() - before);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(server.beat()["positionSeconds"], 200.0);
    assert!(!server.beat()["playedAt"].is_null());
    cleanup(&client);
}

#[test]
fn a_reopening_goes_to_what_was_asked_and_tells_what_was_shown() {
    let (server, client) = server("asked");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, t);
    m.handle(Command::Seek(400.0), t);
    m.handle(Command::Pause(true), t);
    player_failed(&mut m, t);
    let load = opened(&updates).load;
    assert_eq!((load.start, load.paused), (400.0, true));
    m.finish();
    assert_eq!(server.beat()["positionSeconds"], 200.0, "the last position shown");
    cleanup(&client);
}

fn unreached(m: &mut Machine, read: Option<bool>, data_to: Option<f64>) {
    m.handle(Command::Unreached { load: m.load, read, data_to }, Instant::now());
}

fn over(updates: &Receiver<Update>) -> bool {
    std::iter::from_fn(|| updates.try_recv().ok()).any(|u| matches!(u, Update::Ended))
}

#[test]
fn a_film_shorter_than_its_stated_length_ends_as_watched() {
    let (server, client) = server("overstated");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, t);
    m.handle(Command::Seek(599.0), t);
    unreached(&mut m, Some(true), Some(588.0));
    assert!(over(&updates));
    assert_eq!(server.beat()["positionSeconds"], 600.0);
    m.finish();
    cleanup(&client);
}

#[test]
fn data_that_stops_far_from_the_end_is_an_incomplete_file_at_once() {
    let (server, client) = server("truncated");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, t);
    m.handle(Command::Seek(400.0), t);
    unreached(&mut m, Some(true), Some(199.0));
    assert_eq!(failure(&updates), PlaybackError::Truncated);
    m.finish();
    assert_eq!(server.beat()["positionSeconds"], 200.0, "nothing past the data");
    cleanup(&client);
}

#[test]
fn a_stream_not_read_to_its_end_gets_a_new_session() {
    let (_server, client) = server("broken");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, t);
    m.handle(Command::Seek(599.0), t);
    unreached(&mut m, None, None);
    assert_eq!(opened(&updates).load.start, 599.0);
    unreached(&mut m, None, None);
    assert_eq!(opened(&updates).load.start, 599.0, "never the file's fault");
    m.finish();
    cleanup(&client);
}

#[test]
fn a_known_size_not_read_is_the_file_the_second_time() {
    let (_server, client) = server("cut-mp4");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, t);
    m.handle(Command::Seek(400.0), t);
    unreached(&mut m, Some(false), None);
    assert_eq!(opened(&updates).load.start, 400.0);
    unreached(&mut m, Some(false), None);
    assert_eq!(failure(&updates), PlaybackError::Truncated);
    m.finish();
    cleanup(&client);
}

#[test]
fn data_near_the_end_is_the_end_whatever_was_read() {
    for (name, transcode, read) in [("big-index", false, Some(false)), ("converted", true, Some(true))] {
        let (server, client) = server(name);
        server.transcode.store(transcode, Ordering::SeqCst);
        let t = Instant::now();
        let (mut m, updates) = machine(&client, film());
        opened(&updates);
        report(&mut m, 200.0, false, t);
        m.handle(Command::Seek(599.0), t);
        unreached(&mut m, read, Some(590.0));
        assert!(over(&updates), "{name}");
        m.finish();
        cleanup(&client);
    }
}

#[test]
fn a_converted_film_is_never_called_incomplete() {
    let (server, client) = server("converted-broken");
    server.transcode.store(true, Ordering::SeqCst);
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 200.0, false, t);
    m.handle(Command::Seek(599.0), t);
    unreached(&mut m, Some(true), None);
    assert_eq!(opened(&updates).load.start, 599.0);
    unreached(&mut m, Some(true), None);
    assert_eq!(opened(&updates).load.start, 599.0, "no data known near the end either");
    m.finish();
    cleanup(&client);
}

#[test]
fn a_cut_file_that_shows_its_last_picture_is_still_incomplete() {
    let (_server, client) = server("last-picture");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 179.9, false, t);
    unreached(&mut m, Some(false), Some(180.0));
    opened(&updates);
    report(&mut m, 179.9, false, t);
    unreached(&mut m, Some(false), Some(180.0));
    assert_eq!(failure(&updates), PlaybackError::Truncated);
    m.finish();
    cleanup(&client);
}

#[test]
fn two_breaks_with_play_between_are_not_the_file_s() {
    let (_server, client) = server("two-breaks");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 100.0, false, t);
    unreached(&mut m, Some(false), Some(130.0));
    opened(&updates);
    report(&mut m, 300.0, false, t);
    unreached(&mut m, Some(false), Some(330.0));
    assert_eq!(opened(&updates).load.start, 300.0);
    m.finish();
    cleanup(&client);
}

#[test]
fn a_position_not_yet_shown_is_not_told() {
    let (server, client) = server("unshown");
    let mut player = FakePlayer::default();
    let mut playback = Playback::start(client.clone(), caps(), film());
    drive(&mut playback, &mut player, |_| server.beats() == 1);
    player.seeking = true;
    player.position.seconds = 590.0;
    playback.sync(&mut player);
    drop(playback.leave().join());
    assert_eq!(server.beat()["positionSeconds"], 125.4);
    cleanup(&client);
}

#[test]
fn leaving_a_resumed_film_at_once_keeps_its_place() {
    let (server, client) = server("kept");
    let t = Instant::now();
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 115.4, false, t);
    assert_eq!(server.beat()["positionSeconds"], 115.4, "what shows");
    m.finish();
    assert_eq!(server.beat()["positionSeconds"], 125.4, "the kept place is saved");
    assert!(server.beat()["playedAt"].is_u64());

    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 115.4, false, t);
    report(&mut m, 126.0, false, t + Duration::from_secs(11));
    report(&mut m, 20.0, false, t + Duration::from_secs(12));
    m.finish();
    assert_eq!(server.beat()["positionSeconds"], 20.0, "once passed, what shows");

    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 115.4, false, t);
    m.handle(Command::Seek(20.0), t);
    m.handle(Command::Forget, t);
    report(&mut m, 20.0, false, t);
    m.finish();
    assert_eq!(server.beat()["positionSeconds"], 20.0, "the viewer went back");

    // Another version, or a retry, takes the kept place over.
    let (mut m, updates) = machine(&client, Request { start_at: Some(115.4), kept: Some(125.4), ..film() });
    assert_eq!(opened(&updates).load.start, 115.4);
    report(&mut m, 118.0, false, t);
    m.finish();
    assert_eq!(server.beat()["positionSeconds"], 125.4);

    // A jump that is not the viewer's, the step back after a pause, keeps it.
    let (mut m, updates) = machine(&client, film());
    opened(&updates);
    report(&mut m, 118.0, false, t);
    m.handle(Command::Seek(113.0), t);
    report(&mut m, 113.0, false, t);
    m.finish();
    assert_eq!(server.beat()["positionSeconds"], 125.4);

    let (mut m, updates) = machine(&client, Request { start_at: Some(300.0), ..film() });
    assert_eq!(opened(&updates).load.start, 300.0, "a place given is that place");
    report(&mut m, 290.0, false, t);
    assert_eq!(server.beat()["positionSeconds"], 290.0);

    let track = Some(Track { item_id: 77, level: 0.0 });
    let (_m, updates) = machine(&client, Request { track, ..film() });
    assert_eq!(opened(&updates).load.start, 125.4, "music resumes where it was");
    cleanup(&client);
}

#[test]
fn a_step_back_stops_at_what_was_skipped() {
    let marker = |start_seconds, end_seconds| Some(Marker { start_seconds, end_seconds });
    let markers = Markers { intro: marker(10.0, 70.0), outro: marker(500.0, 560.0) };
    assert_eq!(stepped_back(75.0, 10.0, markers), 70.0);
    assert_eq!(stepped_back(565.0, 5.0, markers), 560.0);
    assert_eq!(stepped_back(30.0, 10.0, markers), 20.0, "inside it");
    assert_eq!(stepped_back(125.0, 10.0, markers), 115.0);
    assert_eq!(stepped_back(4.0, 10.0, markers), 0.0);
    assert_eq!(stepped_back(0.0, 10.0, Markers::default()), 0.0);
}

#[test]
fn a_replay_shows_a_track_the_viewer_never_picked() {
    let (server, client) = server("replay");
    let prefs = Prefs { subtitle_mode: SubtitleMode::Off, subtitle_language: Some("fr".into()), ..Default::default() };
    let mut playback = Playback::start(client.clone(), caps(), Request { prefs, ..film() });
    let mut player = FakePlayer::default();
    assert_eq!(playback.show_replay(&mut player), None, "nothing open");
    drive(&mut playback, &mut player, |_| server.beats() == 1);
    assert!(player.subtitle.is_none());

    // The sound is English and has no track: the account's French, the file beside the film.
    assert!(playback.show_replay(&mut player).is_some());
    assert!(matches!(&player.subtitle, Some(SubtitleSource::Url(url)) if url.contains("/subtitles/41/download")));
    assert_eq!(playback.info().subtitle_index, None, "the list still says off");
    playback.end_replay(&mut player);
    assert!(player.subtitle.is_none());
    playback.show_replay(&mut player);
    drop(playback.leave().join());
    assert_eq!(server.beat()["subtitleId"], Value::Null);
    cleanup(&client);
}

#[test]
fn a_slow_resume_place_does_not_hold_the_start() {
    let (server, client) = server("slow-place");
    server.slow.store(true, Ordering::SeqCst);
    let asked = Instant::now();
    let (_m, updates) = machine(&client, film());
    assert_eq!(opened(&updates).load.start, 125.4, "the server's own place");
    assert!(asked.elapsed() < Duration::from_secs(3));
    assert!(!server.last("POST /api/stream/9/playback-info").0.contains("startAt"));
    cleanup(&client);
}

#[test]
fn the_token_of_the_expected_file_is_asked_once_and_again_when_the_guess_was_wrong() {
    let (server, client) = server("likely");
    let tokens = |request: Request| {
        let before = server.count("POST /api/auth/stream-token");
        let (mut m, updates) = machine(&client, request);
        let url = opened(&updates).load.url.clone();
        assert!(url.contains("/api/stream/9?token=st"), "{url}");
        m.finish();
        server.count("POST /api/auth/stream-token") - before
    };
    assert_eq!(tokens(Request { likely_file: Some(9), ..film() }), 1);
    assert_eq!(tokens(Request { likely_file: Some(77), ..film() }), 2, "asked again for the file that plays");
    cleanup(&client);
}

#[test]
fn a_playlist_says_itself_whether_something_follows() {
    let (server, client) = server("queued");
    let (mut m, updates) = machine(&client, Request { queued: Some(true), ..film() });
    opened(&updates);
    report(&mut m, 125.4, false, Instant::now());
    assert_eq!(server.beat()["hasNext"], true);
    m.finish();
    cleanup(&client);
}
