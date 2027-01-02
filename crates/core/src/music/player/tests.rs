use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;
use crate::api::tests::{change_account, cleanup, client, serve};
use crate::playback::{Load, PlayerEvent, SubtitleSource};

#[derive(Default)]
struct Server {
    log: Mutex<Vec<(String, String)>>,
    /// Answers every opening while it is set.
    refuse: Mutex<Option<u16>>,
    /// The tracks whose file is gone.
    gone: Mutex<Vec<i64>>,
}

impl Server {
    fn all(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().map(|(t, _)| t.clone()).collect()
    }

    fn count(&self, prefix: &str) -> usize {
        self.all().iter().filter(|t| t.starts_with(prefix)).count()
    }

    fn beats(&self) -> Vec<Value> {
        let log = self.log.lock().unwrap();
        log.iter().filter(|(t, _)| t == "PUT /api/playback/media/7/state").map(|(_, b)| serde_json::from_str(b).unwrap()).collect()
    }
}

/// Plays nothing; `end` does what a file that ends does.
#[derive(Default)]
struct Deck {
    events: VecDeque<PlayerEvent>,
    url: String,
    chained: Option<String>,
    level: Option<f64>,
    position: Position,
}

impl Deck {
    fn end(&mut self) {
        self.events.push_back(PlayerEvent::Ended);
        if let Some(url) = self.chained.take() {
            self.url = url;
            self.position = Position { seconds: 0.0, ..self.position };
            self.events.push_back(PlayerEvent::Ready);
        }
    }
}

impl Player for Deck {
    fn load(&mut self, load: &Load) {
        (self.url, self.level) = (load.url.clone(), load.music);
        self.position = Position { seconds: load.start, duration: 120.0, paused: load.paused };
        self.events.push_back(PlayerEvent::Ready);
    }
    fn line_up(&mut self, load: Option<&Load>) {
        self.chained = load.map(|l| l.url.clone());
    }
    fn set_paused(&mut self, paused: bool) {
        self.position.paused = paused;
    }
    fn seek(&mut self, seconds: f64) {
        self.position.seconds = seconds;
    }
    fn stop(&mut self) {
        (self.url, self.chained) = (String::new(), None);
        self.events.clear();
    }
    fn set_audio(&mut self, _: usize) {}
    fn set_subtitle(&mut self, _: Option<&SubtitleSource>, _: bool) {}
    fn position(&self) -> Position {
        self.position
    }
    fn poll(&mut self) -> Option<PlayerEvent> {
        self.events.pop_front()
    }
}

struct Stage {
    server: Arc<Server>,
    client: Arc<Client>,
    music: Music,
    deck: Deck,
}

impl Stage {
    /// Three tracks, the one at `start` playing.
    fn new(name: &str, start: usize) -> Self {
        let server = Arc::new(Server::default());
        let state = server.clone();
        let base = serve(move |target, _, body| {
            state.log.lock().unwrap().push((target.into(), body.into()));
            let whole = !body.contains(r#""supportsDirectPlay":false"#);
            let path = target.split_once(' ').unwrap().1.split('?').next().unwrap();
            match path {
                "/api/auth/stream-token" => (201, r#"{"streamToken":"st"}"#.into()),
                p if p.ends_with("/playback-info") => {
                    if let Some(status) = *state.refuse.lock().unwrap() {
                        return (status, r#"{"code":"stream_user_at_capacity","limit":1}"#.into());
                    }
                    let item: i64 = p.split('/').nth(3).unwrap().parse().unwrap();
                    if state.gone.lock().unwrap().contains(&item) {
                        return (404, "{}".into());
                    }
                    let file = item + 900;
                    let mut answer = json!({"sessionId": format!("s{item}"), "playMethod": "DirectPlay", "mediaFileId": file,
                        "playUrl": format!("/api/stream/{file}/parts/0?old=1"), "durationSeconds": 120.0, "startAtSeconds": 0});
                    // Books: 50 is one file with chapters, 60 is two files.
                    if item == 50 {
                        answer["startAtSeconds"] = json!(40);
                        answer["chapters"] = json!([{"startSeconds": 0}, {"startSeconds": 30}, {"startSeconds": 60}]);
                    }
                    if item == 60 && whole {
                        answer["parts"] = json!([{"offsetS": 0, "durationS": 50}, {"offsetS": 50, "durationS": 70}]);
                    } else if item == 60 {
                        answer["playMethod"] = json!("DirectStream");
                        answer["playUrl"] = json!("/api/stream/960/item/index.m3u8");
                    }
                    (201, answer.to_string())
                }
                "/api/playback/media/7/state" => (200, String::new()),
                _ => (204, String::new()),
            }
        });
        let client = Arc::new(client(name, &base, Some(("a", "r"))));
        let song = |item| Song { item, album: 7, seconds: 120.0, gain: Some(-3.0), ..Song::default() };
        let queue = Queue::new([1, 2, 3].map(song).to_vec(), start).unwrap();
        let caps = DeviceCaps { name: "Box".into(), hdr10: false, h264_4k: false, hevc: true, hevc_4k: true, max_bitrate: 0 };
        let music = Music::start(client.clone(), caps, queue, Start::default(), Status { volume: 40, ..Status::default() });
        let mut stage = Self { server, client, music, deck: Deck::default() };
        stage.until(|s| !s.music.waiting() && s.server.beats().len() == 1);
        stage
    }

    fn until(&mut self, done: impl Fn(&Self) -> bool) -> Vec<News> {
        let (limit, mut news) = (Instant::now() + Duration::from_secs(5), Vec::new());
        while !done(self) {
            assert!(Instant::now() < limit, "never came: {:?}", self.server.all());
            news.extend(self.music.tick(&mut self.deck));
            std::thread::sleep(Duration::from_millis(2));
        }
        news
    }

    fn item(&self) -> i64 {
        self.music.song().item
    }

    fn done(self) {
        self.music.shutdown();
        cleanup(&self.client);
    }
}

#[test]
fn a_track_is_an_item_of_its_album() {
    let s = Stage::new("track", 1);
    assert!(s.deck.url.ends_with("/api/stream/902/parts/0?token=st&sid=s2"), "one clean address");
    assert_eq!(s.deck.level, Some(-3.0));
    assert_eq!(s.server.count("POST /api/stream/"), 0, "the file route has no track");
    let beat = &s.server.beats()[0];
    assert_eq!((beat["itemId"].clone(), beat["mediaFileId"].clone()), (json!(2), json!(902)));
    assert_eq!((beat["positionSeconds"].clone(), beat["state"].clone()), (json!(0.0), json!("playing")));
    assert_eq!(beat["queue"], json!({"itemIds": [1, 2, 3], "index": 1, "shuffle": false, "repeat": "off"}));
    s.done();
}

#[test]
fn the_next_track_is_chained_and_speaks_once_the_first_is_over() {
    let mut s = Stage::new("chain", 0);
    s.deck.seek(105.0);
    s.until(|s| s.deck.chained.is_some());
    assert!(s.server.beats().iter().all(|b| b["itemId"] == 1), "not heard yet");
    assert_eq!(s.item(), 1);

    s.deck.end();
    let news = s.until(|s| s.server.beats().iter().any(|b| b["itemId"] == 2));
    assert_eq!((news, s.item()), (vec![News::Song], 2));
    assert!(s.deck.url.contains("/902/"));
    let log = s.server.all();
    let released = log.iter().position(|t| t == "DELETE /api/stream/sessions/s1").unwrap();
    assert!(released < log.iter().rposition(|t| t.starts_with("PUT ")).unwrap());
    let beats = s.server.beats();
    let (last, first) = beats.split_at(beats.iter().position(|b| b["itemId"] == 2).unwrap());
    assert_eq!((last[last.len() - 1]["positionSeconds"].clone(), last[last.len() - 1]["queue"].clone()), (json!(120.0), Value::Null));
    assert_eq!((first[0]["positionSeconds"].clone(), first[0]["queue"]["index"].clone()), (json!(0.0), json!(1)));
    s.done();
}

#[test]
fn a_change_of_the_queue_drops_what_was_chained() {
    let mut s = Stage::new("edit", 0);
    s.deck.seek(110.0);
    s.until(|s| s.deck.chained.is_some());
    s.music.cycle_repeat(&mut s.deck);
    assert!(s.deck.chained.is_none());
    s.until(|s| s.server.count("DELETE /api/stream/sessions/s2") == 1 && s.server.beats().iter().any(|b| b["queue"]["repeat"] == "all"));
    // Repeating one track chains it to itself.
    s.music.cycle_repeat(&mut s.deck);
    s.until(|s| s.deck.chained.as_ref().is_some_and(|url| url.contains("/901/")));
    s.deck.end();
    s.until(|s| s.server.beats().iter().rev().take(1).any(|b| b["positionSeconds"] == 0.0));
    assert_eq!(s.item(), 1);
    s.done();
}

#[test]
fn the_other_apps_hear_of_the_volume_and_of_a_next_track() {
    let mut stage = Stage::new("status", 1);
    let told = |s: &Stage| s.server.beats().last().map(|b| (b["volume"].as_f64(), b["hasNext"].as_bool())).unwrap();
    assert_eq!(told(&stage), (Some(0.4), Some(true)));
    stage.music.report(Status { volume: 60, ..Status::default() });
    stage.until(|s| told(s) == (Some(0.6), Some(true)));
    assert!(stage.music.next(&mut stage.deck));
    stage.until(|s| told(s) == (Some(0.6), Some(false)));
    stage.music.taken_over("s2");
    stage.music.taken_over("s3");
    let limit = Instant::now() + Duration::from_secs(5);
    while stage.music.tick(&mut stage.deck) != Some(News::Superseded) {
        assert!(Instant::now() < limit);
    }
    stage.done();
}

#[test]
fn the_music_never_goes_on_as_another_account() {
    let mut s = Stage::new("turn", 0);
    s.deck.seek(105.0);
    // The seek's beat is sent by another thread: it has to arrive before the count.
    s.until(|s| s.deck.chained.is_some() && s.server.beats().iter().any(|b| b["positionSeconds"] == 105.0));
    let before = s.server.all().len();
    change_account(&s.client);
    s.deck.end();
    s.music.tick(&mut s.deck);
    assert!(s.music.next(&mut s.deck), "a track not opened yet");
    let Stage { server, client, music, .. } = s;
    music.shutdown();
    assert_eq!(server.all().len(), before);
    cleanup(&client);
}

#[test]
fn skipping_ends_a_session_before_the_next_opens() {
    let mut s = Stage::new("skip", 0);
    assert!(s.music.next(&mut s.deck));
    s.until(|s| s.deck.url.contains("/902/"));
    let log = s.server.all();
    let at = |what: &str| log.iter().position(|t| t.starts_with(what)).unwrap();
    assert!(at("DELETE /api/stream/sessions/s1") < at("POST /api/items/2/"));

    s.until(|s| !s.music.waiting());
    s.deck.seek(10.0);
    s.until(|s| s.music.position().seconds == 10.0);
    s.music.previous(&mut s.deck);
    assert_eq!((s.item(), s.deck.position.seconds), (2, 0.0));
    s.music.previous(&mut s.deck);
    assert_eq!(s.item(), 1);
    s.until(|s| s.deck.url.contains("/901/") && !s.music.waiting());
    s.music.go(&mut s.deck, 2);
    assert!(!s.music.next(&mut s.deck), "the last one");
    s.done();
}

#[test]
fn after_the_last_track_playing_starts_it_again() {
    let mut s = Stage::new("end", 2);
    s.deck.seek(119.0);
    s.until(|s| s.music.position().seconds == 119.0);
    s.deck.end();
    assert_eq!(s.until(|s| s.music.position().paused), [News::Song]);
    assert_eq!((s.item(), s.music.position().seconds, s.music.waiting()), (3, 0.0, false));
    s.music.toggle(&mut s.deck);
    s.until(|s| s.server.count("POST /api/items/3/") == 2 && !s.music.waiting());
    s.music.toggle(&mut s.deck);
    assert!(s.deck.position.paused);
    s.done();
}

#[test]
fn an_account_with_one_stream_opens_the_next_track_in_its_turn() {
    let mut s = Stage::new("one", 0);
    *s.server.refuse.lock().unwrap() = Some(409);
    s.deck.seek(105.0);
    s.until(|s| s.music.refused);
    *s.server.refuse.lock().unwrap() = None;
    s.deck.end();
    s.until(|s| s.deck.url.contains("/902/"));
    assert_eq!(s.server.count("POST /api/items/2/"), 2, "asked once ahead");

    *s.server.refuse.lock().unwrap() = Some(404);
    s.until(|s| !s.music.waiting());
    s.music.next(&mut s.deck);
    assert_eq!(s.until(|s| s.music.position().paused), [News::Failed(PlaybackError::FileMissing)]);
    s.done();
}

#[test]
fn a_song_that_cannot_be_read_is_skipped() {
    let mut s = Stage::new("skip", 0);
    s.server.gone.lock().unwrap().push(2);
    s.music.next(&mut s.deck);
    let news = s.until(|s| s.deck.url.contains("/903/") && !s.music.waiting());
    assert_eq!((news, s.item()), (vec![News::Failed(PlaybackError::FileMissing)], 3));
    s.done();
}

#[test]
fn three_songs_in_a_row_that_cannot_be_read_stop_the_queue() {
    let mut s = Stage::new("dead", 0);
    s.music.cycle_repeat(&mut s.deck);
    assert_eq!(s.music.queue().repeat, super::super::queue::Repeat::All);
    s.server.gone.lock().unwrap().extend([1, 2, 3]);
    s.music.next(&mut s.deck);
    let news = s.until(|s| s.music.position().paused && !s.music.waiting() && s.deck.url.is_empty());
    assert_eq!(news.len(), 3);
    for _ in 0..50 {
        assert_eq!(s.music.tick(&mut s.deck), None);
    }
    s.done();
}

#[test]
fn a_pause_or_a_play_pressed_while_a_track_opens_is_kept() {
    let mut s = Stage::new("early", 0);
    for (item, presses) in [(2, vec![true]), (3, vec![true, false])] {
        s.music.next(&mut s.deck);
        assert!(s.music.waiting());
        presses.iter().for_each(|&paused| s.music.set_paused(&mut s.deck, paused));
        let paused = presses.last() == Some(&true);
        s.until(|s| s.server.beats().iter().any(|b| b["itemId"] == item));
        assert_eq!((s.music.position().paused, s.deck.position.paused), (paused, paused));
        let first = s.server.beats().into_iter().find(|b| b["itemId"] == item).unwrap();
        assert_eq!(first["state"], if paused { "paused" } else { "playing" });
    }
    s.done();
}

#[test]
fn a_queue_handed_over_paused_plays_when_asked_before_its_file_is_there() {
    let mut s = Stage::new("handed-play", 0);
    let queue = Queue::new(vec![Song { item: 3, album: 7, seconds: 120.0, ..Song::default() }], 0).unwrap();
    s.music.replace(&mut s.deck, queue, Start { at: Some(61.5), paused: true }, Status::default());
    assert!(s.music.waiting() && s.music.position().paused);
    s.music.set_paused(&mut s.deck, false);
    s.until(|s| s.server.beats().iter().any(|b| b["itemId"] == 3));
    assert_eq!((s.music.position().paused, s.deck.position.paused), (false, false));
    let first = s.server.beats().into_iter().find(|b| b["itemId"] == 3).unwrap();
    assert_eq!((first["state"].clone(), first["positionSeconds"].clone()), (json!("playing"), json!(61.5)));
    s.done();
}

#[test]
fn a_queue_of_another_app_starts_where_and_as_it_was() {
    let mut s = Stage::new("handed", 0);
    s.music.cycle_repeat(&mut s.deck);
    let queue = Queue::new(vec![Song { item: 3, album: 7, seconds: 120.0, ..Song::default() }], 0).unwrap();
    let answer = Some(crate::remote::Answer { id: crate::remote::Asked { id: "c1".into(), turn: 0 }, refused: None });
    s.music.replace(&mut s.deck, queue, Start { at: Some(61.5), paused: true }, Status { answer, ..Status::default() });
    s.until(|s| s.server.beats().iter().any(|b| b["itemId"] == 3));
    assert_eq!((s.deck.position.seconds, s.deck.position.paused), (61.5, true));
    let beats = s.server.beats();
    let (old, new) = beats.split_at(beats.iter().position(|b| b["itemId"] == 3).unwrap());
    assert!(old.iter().all(|b| b["lastCmdId"].is_null()), "only what was asked for answers");
    assert_eq!((new[0]["lastCmdId"].clone(), new[0]["state"].clone()), (json!("c1"), json!("paused")));
    assert_eq!((new[0]["positionSeconds"].clone(), new[0]["queue"]["repeat"].clone()), (json!(61.5), json!("off")));
    s.done();
}

#[test]
fn a_jump_survives_a_reopened_stream() {
    let mut s = Stage::new("jump", 0);
    s.deck.events.push_back(PlayerEvent::Failed);
    s.music.tick(&mut s.deck);
    assert!(s.music.waiting());
    s.music.seek(&mut s.deck, 60.0);
    s.until(|s| !s.music.waiting() && s.deck.position.seconds == 60.0);
    s.done();
}

/// The book `item`, resumed as its page asks it.
fn book(name: &str, item: i64) -> Stage {
    let mut s = Stage::new(name, 0);
    let queue = Queue::new(vec![Song { item, album: 7, seconds: 120.0, spoken: true, ..Song::default() }], 0).unwrap();
    s.music.replace(&mut s.deck, queue, Start::default(), Status::default());
    s.until(|s| !s.music.waiting() && s.server.beats().iter().any(|b| b["itemId"] == item));
    s
}

#[test]
fn a_book_resumes_where_the_account_stopped_and_says_where_it_is() {
    let mut s = book("book", 50);
    let opened = format!("POST /api/items/{}/playback-info", 50);
    assert!(s.server.all().contains(&opened), "no start asked for: {:?}", s.server.all());
    assert_eq!((s.deck.position.seconds, s.music.position().seconds), (40.0, 40.0));
    let beat = s.server.beats().into_iter().find(|b| b["itemId"] == 50).unwrap();
    assert_eq!((beat["positionSeconds"].clone(), beat["mediaFileId"].clone()), (json!(40.0), json!(950)));
    assert!(beat.get("stemMode").is_none() && beat.get("canShiftKey").is_none(), "a book is not sung");
    s.music.set_rate(1.5);
    s.music.seek(&mut s.deck, 70.0);
    s.until(|s| s.server.beats().iter().any(|b| b["positionSeconds"] == 70.0 && b["playbackRate"] == 1.5));
    s.done();
}

#[test]
fn next_and_previous_move_by_chapters_and_the_sleep_timer_stops_at_the_end_of_one() {
    let mut s = book("chapters", 50);
    assert!(s.music.next(&mut s.deck));
    assert_eq!(s.deck.position.seconds, 60.0);
    s.music.previous(&mut s.deck);
    assert_eq!((s.deck.position.seconds, s.music.song().item), (30.0, 50));
    s.music.jump(&mut s.deck, -spoken::BACK);
    assert_eq!(s.deck.position.seconds, 15.0);

    while s.music.sleep() != Some(Sleep::Chapter) {
        s.music.cycle_sleep();
    }
    s.deck.seek(29.0);
    s.until(|s| s.music.position().seconds == 29.0);
    assert!(!s.deck.position.paused);
    s.deck.seek(30.0);
    s.until(|s| s.deck.position.paused);
    assert_eq!(s.music.sleep(), None);
    s.done();
}

#[test]
fn next_chapter_leaves_the_place_to_resume_while_a_book_opens() {
    let mut s = Stage::new("opening", 0);
    let queue = Queue::new(vec![Song { item: 50, album: 7, seconds: 120.0, spoken: true, ..Song::default() }], 0).unwrap();
    s.music.replace(&mut s.deck, queue, Start::default(), Status::default());
    // The chapters are known before the player is ready.
    s.until(|s| !s.music.chapters().is_empty());
    assert!(s.music.waiting() && s.music.next(&mut s.deck));
    s.until(|s| !s.music.waiting());
    assert_eq!(s.deck.position.seconds, 40.0);
    s.done();
}

#[test]
fn a_book_of_several_files_plays_as_one_stream_with_a_chapter_per_file() {
    let mut s = book("parts", 60);
    assert!(s.deck.url.contains("/api/stream/960/item/index.m3u8"), "{}", s.deck.url);
    assert_eq!(s.server.count("POST /api/items/60/"), 2);
    assert_eq!(s.server.count("DELETE /api/stream/sessions/s60"), 1);
    assert_eq!(s.music.chapters().iter().map(|c| c.start_seconds).collect::<Vec<_>>(), [0.0, 50.0]);
    s.music.next(&mut s.deck);
    assert_eq!(s.deck.position.seconds, 50.0);
    s.done();
}

#[test]
fn a_change_of_key_reopens_the_song_at_its_place() {
    let mut stage = Stage::new("music-key", 0);
    stage.deck.position.seconds = 30.0;
    stage.until(|s| s.music.position().seconds == 30.0);
    stage.music.set_pitch(&mut stage.deck, 40);
    stage.until(|s| !s.music.waiting() && s.server.count("POST /api/items/1/playback-info") == 2);
    assert_eq!(stage.server.count("POST /api/items/1/playback-info?startAt=30&pitchSemitones=12"), 1);
    assert_eq!((stage.music.pitch(), stage.deck.position.seconds), (12, 30.0));
    stage.music.next(&mut stage.deck);
    stage.until(|s| !s.music.waiting());
    assert_eq!((stage.music.pitch(), stage.server.count("POST /api/items/2/playback-info?startAt=0&")), (0, 0));
    stage.done();
}

#[test]
fn a_key_that_cannot_be_had_leaves_the_song_as_it_was() {
    let mut stage = Stage::new("music-key-refused", 0);
    *stage.server.refuse.lock().unwrap() = Some(429);
    stage.music.set_pitch(&mut stage.deck, 2);
    stage.until(|s| s.music.pitch() == 0);
    *stage.server.refuse.lock().unwrap() = None;
    stage.until(|s| !s.music.waiting());
    assert_eq!(stage.item(), 1);
    stage.done();
}

#[test]
fn the_same_song_chained_after_itself_keeps_its_key() {
    let mut stage = Stage::new("music-key-twice", 0);
    let song = Song { item: 1, album: 7, seconds: 120.0, ..Song::default() };
    let queue = Queue::new(vec![song.clone(), song], 0).unwrap();
    stage.music.replace(&mut stage.deck, queue, Start::default(), Status::default());
    stage.until(|s| !s.music.waiting());
    stage.deck.position.seconds = 30.0;
    stage.until(|s| s.music.position().seconds == 30.0);
    stage.music.set_pitch(&mut stage.deck, 2);
    stage.until(|s| !s.music.waiting());
    stage.deck.seek(105.0);
    stage.until(|s| s.deck.chained.is_some());
    assert_eq!(stage.server.count("POST /api/items/1/playback-info?startAt=0&pitchSemitones=2"), 1);
    stage.done();
}

#[test]
fn a_song_started_again_counts_as_a_new_start() {
    let mut stage = Stage::new("music-again", 2);
    stage.music.set_alone(&mut stage.deck, true);
    (0..2).for_each(|_| stage.music.cycle_repeat(&mut stage.deck));
    assert_eq!(stage.music.queue().repeat, crate::music::queue::Repeat::One);
    stage.deck.end();
    stage.until(|s| s.music.starts() == 1);
    assert_eq!((stage.item(), stage.music.position().paused), (3, true), "the stage prepares it again");
    stage.done();
}
