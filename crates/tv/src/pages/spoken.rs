//! A podcast and its episodes, or an audiobook and its chapters.

use std::time::{SystemTime, UNIX_EPOCH};

use fliks_core::api::{Client, Result};
use fliks_core::focus::Key;
use fliks_core::models::{List, Media};
use fliks_core::music::queue::Song;
use fliks_core::playback::Chapter;
use fliks_core::spoken::{self, Edition, Episode};
use slint::ComponentHandle;

use super::choice::ChoicePage;
use super::{Cmd, Cx, Page};
use crate::draw;
use crate::images::Spec;
use crate::sheet::row;
use crate::songs::{Line, SongList};
use crate::{AppWindow, Card, Row, Screen, SpokenData, Title};

/// The height the rows have.
const ROOM: f32 = 900.0;

pub struct SpokenPage {
    media: Media,
    /// The edition of a book picked here, else the one last listened to.
    picked: Option<i64>,
    chapters: Vec<Chapter>,
    loaded: bool,
    button: usize,
    on_rows: bool,
    at: usize,
    rows: SongList,
}

impl SpokenPage {
    pub fn new(media: Media) -> Self {
        Self { media, picked: None, chapters: Vec::new(), loaded: false, button: 0, on_rows: false, at: 0, rows: SongList::default() }
    }

    fn episodes(&self) -> &[Episode] {
        self.media.podcast.as_ref().map_or(&[], |p| &p.episodes)
    }

    fn edition(&self) -> Option<&Edition> {
        let book = self.media.book.as_ref()?;
        book.audio().find(|e| Some(e.id) == self.picked).or_else(|| book.current())
    }

    /// How much of the edition shown was heard, 0 to 1.
    fn heard(&self) -> f64 {
        let progress = self.media.book.as_ref().and_then(|b| b.progress.as_ref());
        progress.filter(|p| Some(p.edition_id) == self.edition().map(|e| e.id)).map_or(0.0, |p| p.progression)
    }

    fn count(&self) -> usize {
        if self.media.podcast.is_some() { self.episodes().len() } else { self.chapters.len() }
    }

    /// What "Latest episode" or "Listen" plays.
    fn first(&self) -> Option<Song> {
        let item = match self.edition() {
            Some(edition) => edition.item_id?,
            None => self.episodes().iter().find(|e| e.has_file)?.item_id,
        };
        self.media.song_of(item)
    }

    /// The row in focus: an episode where it stopped, a chapter from its start.
    fn row(&self) -> Option<(Song, Option<f64>)> {
        if self.media.podcast.is_some() {
            return Some((self.media.song_of(self.episodes().get(self.at)?.item_id)?, None));
        }
        let start = self.chapters.get(self.at)?.start_seconds;
        Some((self.media.song_of(self.edition()?.item_id?)?, Some(start)))
    }

    fn editions(&self) -> usize {
        self.media.book.as_ref().map_or(0, |b| b.audio().count())
    }

    fn set(&mut self, media: Media, chapters: Vec<Chapter>) {
        self.media = media;
        // A book opens on the chapter it is at.
        if !self.loaded {
            let seconds = self.edition().and_then(|e| e.duration_seconds).unwrap_or(0.0) * self.heard();
            self.at = spoken::chapter_at(&chapters, seconds).filter(|_| seconds > 0.0).unwrap_or(0);
        }
        self.chapters = chapters;
        self.at = self.at.min(self.count().saturating_sub(1));
        self.on_rows |= self.first().is_none() && self.count() > 0;
        self.loaded = true;
    }

    /// The answer of an edition no longer picked shows nothing.
    fn answered(&mut self, asked: Option<i64>, media: Media, chapters: Vec<Chapter>) {
        if self.picked == asked {
            self.set(media, chapters);
        }
    }

    fn move_to(&mut self, key: Key) {
        let buttons = self.first().is_some();
        let last = usize::from(self.editions() > 1);
        match key {
            Key::Up if self.on_rows && self.at == 0 => self.on_rows = !buttons,
            Key::Up if self.on_rows => self.at -= 1,
            Key::Down if self.on_rows => self.at = (self.at + 1).min(self.count().saturating_sub(1)),
            Key::Down if self.count() > 0 => self.on_rows = true,
            Key::Left if self.on_rows => self.on_rows = !buttons,
            Key::Left => self.button = self.button.saturating_sub(1),
            Key::Right if self.button < last && !self.on_rows => self.button += 1,
            Key::Right if self.count() > 0 => self.on_rows = true,
            _ => {}
        }
    }

    fn pick(&self, cx: &mut Cx) {
        let Some(book) = &self.media.book else { return };
        let shown = self.edition().map(|e| e.id);
        let options = book.audio().map(|e| Row { text: e.name().into(), check: Some(e.id) == shown, ..row() }).collect();
        cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::Edition, options))));
    }
}

/// Year, month and day of a date as the server writes it.
fn date(written: &str) -> Option<(i32, i32, i32)> {
    let mut parts = written.get(..10)?.split('-').map(|p| p.parse::<i32>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn episode_line(episode: &Episode, today: i64) -> Line<'_> {
    let length = episode.duration_seconds.unwrap_or(0.0);
    let started = episode.started();
    Line {
        item: episode.item_id,
        title: &episode.title,
        date: episode.published_at.as_deref().and_then(date),
        seconds: started.map_or(length, |at| (length - at).max(0.0)),
        left: started.is_some(),
        progress: started.filter(|_| length > 0.0).map_or(0.0, |at| (at / length).min(1.0) as f32),
        fresh: episode.new_on(today),
        played: episode.played,
        missing: !episode.has_file,
        ..Line::default()
    }
}

fn read(c: &Client, id: i64, picked: Option<i64>) -> Result<(Media, Vec<Chapter>)> {
    let media: Media = c.get(&format!("/api/media/{id}"))?;
    let book = media.book.as_ref();
    let edition = book.and_then(|b| b.audio().find(|e| Some(e.id) == picked).or_else(|| b.current()));
    // Without its chapters a book still plays.
    let chapters = edition.and_then(|e| c.get::<List<Chapter>>(&format!("/api/media/{id}/editions/{}/chapters", e.id)).ok());
    Ok((media, chapters.map(|l| l.0).unwrap_or_default()))
}

impl Page for SpokenPage {
    fn screen(&self) -> Screen {
        Screen::Spoken
    }

    fn load(&mut self, cx: &mut Cx) {
        let (id, picked) = (self.media.id, self.picked);
        let work = move |c: &Client| read(c, id, picked);
        let done = move |page: &mut Self, _: &mut Cx, (media, chapters): (Media, Vec<Chapter>)| page.answered(picked, media, chapters);
        // Read again, a failure leaves the rows shown.
        if self.loaded { cx.extra(work, done) } else { cx.fetch(work, done) }
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        self.picked = self.media.book.as_ref().and_then(|b| b.audio().nth(index)).map(|e| e.id);
        (self.chapters, self.at) = (Vec::new(), 0);
        self.load(cx);
    }

    fn plays(&self) -> bool {
        self.loaded && self.first().is_some()
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            _ if !self.loaded => {}
            Key::Ok | Key::PlayPause if self.on_rows => {
                cx.cmds.extend(self.row().map(|(song, at)| Cmd::Read(song, at)));
            }
            Key::Ok if self.button == 1 => self.pick(cx),
            Key::Ok | Key::PlayPause => cx.cmds.extend(self.first().map(|song| Cmd::Read(song, None))),
            _ => self.move_to(key),
        }
    }

    fn picture(&self, _size: (f32, f32)) -> Option<Spec> {
        self.media.poster_url.as_deref().map(draw::glow)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<SpokenData>();
        let edition = self.edition();
        let cover = edition.and_then(|e| e.cover_url.as_deref()).or(self.media.poster_url.as_deref());
        let (image, loaded) = draw::ready(&mut cx.images, cover.map(|url| draw::cover(url, 540, 18)));
        data.set_cover(Card { title: self.media.title.as_str().into(), image, loaded, ..Card::default() });
        data.set_podcast(self.media.podcast.is_some());
        data.set_title(self.media.title.as_str().into());
        data.set_by(self.media.author().into());
        data.set_series(self.media.book.as_ref().and_then(|b| b.series()).unwrap_or_default().into());
        let narrators = edition.map(|e| e.narrators.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join(", "));
        data.set_narrators(narrators.unwrap_or_default().into());
        data.set_minutes(draw::minutes(edition.and_then(|e| e.duration_seconds).unwrap_or(0.0)));
        data.set_heard((self.heard() * 100.0).ceil() as i32);
        data.set_editions(self.editions() as i32);
        data.set_playable(!self.loaded || self.first().is_some());
        data.set_loaded(self.loaded);
        data.set_button(if self.on_rows || !cx.focused { -1 } else { self.button as i32 });
        data.set_count(self.count() as i32);

        let playing = cx.music.as_ref().filter(|p| p.music.song().album == self.media.id);
        let focus = (self.at, self.on_rows && cx.focused);
        if self.media.podcast.is_some() {
            let today = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64 / 86_400);
            let now = playing.map(|p| p.music.song().item);
            let episodes = self.media.podcast.as_ref().map_or(&[][..], |p| &p.episodes);
            let line = |i: usize| episode_line(&episodes[i], today);
            self.rows.draw(&mut cx.images, episodes.len(), line, &[], focus, ROOM, false, now);
        } else {
            let item = edition.and_then(|e| e.item_id);
            let now = playing.filter(|p| Some(p.music.song().item) == item);
            let now = now.and_then(|p| spoken::chapter_at(&self.chapters, p.music.position().seconds)).map(|i| i as i64);
            let chapters = &self.chapters;
            let line = |i: usize| Line::chapter(i, &chapters[i]);
            self.rows.draw(&mut cx.images, chapters.len(), line, &[], focus, ROOM, false, now);
        }
        data.set_rows(self.rows.songs.clone().into());
        data.set_scroll(self.rows.scroll);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn page(media: Value) -> SpokenPage {
        SpokenPage::new(serde_json::from_value(media).unwrap())
    }

    fn set(page: &mut SpokenPage, chapters: &[f64]) {
        let chapters = chapters.iter().map(|&start_seconds| Chapter { start_seconds, title: None }).collect();
        page.set(page.media.clone(), chapters);
    }

    #[test]
    fn a_book_opens_on_its_chapter_and_ok_starts_one() {
        let mut book = page(json!({"id": 7, "title": "Dune", "type": "book", "book": {
            "progress": {"editionId": 11, "progression": 0.5},
            "editions": [{"id": 11, "itemId": 111, "family": "audio", "hasFile": true, "durationSeconds": 100}]}}));
        set(&mut book, &[0.0, 40.0, 80.0]);
        assert_eq!((book.at, book.heard(), book.on_rows), (1, 0.5, false));
        assert_eq!(book.row().map(|(s, at)| (s.item, at)), Some((111, Some(40.0))));
        assert_eq!(book.first().map(|s| s.item), Some(111));
        let mut press = |key| {
            book.move_to(key);
            (book.on_rows, book.at, book.button)
        };
        assert_eq!([Key::Right, Key::Up, Key::Up].map(&mut press), [(true, 1, 0), (true, 0, 0), (false, 0, 0)]);
    }

    #[test]
    fn a_late_answer_of_another_edition_shows_nothing() {
        let mut book = page(json!({"id": 7, "title": "Dune", "type": "book"}));
        book.picked = Some(12);
        let chapters = || vec![Chapter { start_seconds: 0.0, title: None }];
        book.answered(Some(11), book.media.clone(), chapters());
        assert!(!book.loaded && book.chapters.is_empty());
        book.answered(Some(12), book.media.clone(), chapters());
        assert_eq!(book.chapters.len(), 1);
    }

    #[test]
    fn a_show_plays_the_latest_episode_that_has_a_file() {
        let mut show = page(json!({"id": 3, "title": "Show", "type": "podcast", "podcast": {"episodes": [
            {"itemId": 31, "title": "Two", "hasFile": false},
            {"itemId": 30, "title": "One", "hasFile": true, "durationSeconds": 100, "positionSeconds": 25,
             "publishedAt": "2026-12-30T08:00:00.000Z"}]}}));
        set(&mut show, &[]);
        assert_eq!(show.first().map(|s| s.item), Some(30));
        assert!(show.row().is_none(), "no file yet");
        let line = episode_line(&show.episodes()[1], spoken::day("2027-01-02").unwrap());
        assert_eq!((line.date, line.seconds, line.left, line.progress, line.fresh), (Some((2026, 12, 30)), 75.0, true, 0.25, false));
    }

    #[test]
    fn a_book_without_audio_plays_nothing() {
        let mut book = page(json!({"id": 1, "title": "x", "type": "book",
            "book": {"editions": [{"id": 1, "itemId": 2, "family": "text", "hasFile": true}]}}));
        set(&mut book, &[]);
        assert!(book.first().is_none() && book.row().is_none() && book.editions() == 0);
    }
}
