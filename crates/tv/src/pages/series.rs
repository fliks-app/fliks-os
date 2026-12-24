use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use fliks_core::api::{Client, Error, User};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Likes, Media, Resume};
use fliks_core::spoiler::{self, Hidden};
use fliks_screen::mpv::redact;
use slint::{ComponentHandle, VecModel};

use super::cast::Cast;
use super::player::Target;
use super::title_buttons::{Buttons, TitleButton, in_row, unresume};
use super::{Cmd, Cx, Page, Sought, confirmed};
use crate::draw::{self, scroll, slots, sync};
use crate::images::{Fit, Spec};
use crate::{AppWindow, EpisodeRow, Screen, SeasonRow, SeriesData};

const SLOTS: usize = 8;
const SEASONS: usize = 6;
const EPISODES: usize = 4;

pub struct SeriesPage {
    media: Media,
    /// `None` until the server says: nothing is toggled blind.
    watched: Option<Vec<i64>>,
    progress: HashMap<i64, f32>,
    liked: bool,
    resume: Option<Resume>,
    /// The server has said whether there is a place to resume.
    resume_read: bool,
    /// Play was asked before it could be told which episode: the [`Sought::mark`] of then.
    asked: Option<u64>,
    /// One of the two answers that name the episode did not come.
    failed: bool,
    cast: Cast,
    buttons: Buttons,
    /// In "Continue watching".
    started: bool,
    /// The dialog that asks before it leaves that row is up.
    leaving: bool,
    season: usize,
    /// Row 0: the buttons, then one row per season.
    left: Focus,
    episodes: Focus,
    on_episodes: bool,
    /// On the episode's "watched" button.
    on_check: bool,
    /// OK was pressed once on a toggle that would lose a position.
    armed: Option<Instant>,
    /// The focus is the person's: a new next episode does not take it.
    held: bool,
    season_first: usize,
    first: usize,
    loaded: bool,
    season_rows: Rc<VecModel<SeasonRow>>,
    episode_rows: Rc<VecModel<EpisodeRow>>,
}

/// Seasons shown: specials only when there is nothing else.
fn trim_seasons(media: &mut Media) {
    media.seasons.sort_by_key(|s| s.season_number);
    if media.seasons.iter().any(|s| s.season_number > 0) {
        media.seasons.retain(|s| s.season_number > 0);
    }
    for season in &mut media.seasons {
        season.episodes.sort_by_key(|e| e.episode_number);
    }
}

impl SeriesPage {
    pub fn new(media: Media) -> Self {
        Self {
            media,
            watched: None,
            progress: HashMap::new(),
            liked: false,
            resume: None,
            resume_read: false,
            asked: None,
            failed: false,
            cast: Cast::default(),
            buttons: Buttons::new(&[TitleButton::Play, TitleButton::Like]),
            started: false,
            leaving: false,
            season: 0,
            left: Focus::new(&[2], Vertical::Remember),
            episodes: Focus::new(&[], Vertical::Align),
            on_episodes: false,
            on_check: false,
            armed: None,
            held: false,
            season_first: 0,
            first: 0,
            loaded: false,
            season_rows: Rc::default(),
            episode_rows: Rc::default(),
        }
    }

    fn episode_count(&self) -> usize {
        self.media.seasons.get(self.season).map_or(0, |s| s.episodes.len())
    }

    fn select_season(&mut self, season: usize) {
        if season != self.season {
            self.season = season;
            self.first = 0;
            self.episodes = Focus::new(&vec![1; self.episode_count()], Vertical::Align);
        }
    }

    /// The episode "Play" starts: the one to resume, else the first not watched.
    fn next_episode(&self) -> Option<(usize, usize)> {
        let all = || {
            self.media.seasons.iter().enumerate().flat_map(|(s, season)| season.episodes.iter().enumerate().map(move |(e, ep)| (s, e, ep)))
        };
        let resumed = self.resume.as_ref().and_then(|r| r.episode_id);
        all()
            .find(|(_, _, ep)| Some(ep.id) == resumed)
            .or_else(|| all().find(|(_, _, ep)| ep.has_file && !self.seen(ep.id)))
            .or_else(|| all().next())
            .map(|(s, e, _)| (s, e))
    }

    fn next_id(&self) -> Option<i64> {
        let (season, episode) = self.next_episode()?;
        Some(self.media.seasons.get(season)?.episodes.get(episode)?.id)
    }

    /// Takes one answer in. The focus goes to the next episode when that one changes, unless it is held.
    fn apply(&mut self, change: impl FnOnce(&mut Self)) {
        let before = self.next_id();
        let on_all = self.markable() && self.left.row() > self.media.seasons.len();
        let season = self.media.seasons.get(self.season);
        let number = season.map(|s| s.season_number);
        let episode = season.and_then(|s| s.episodes.get(self.episodes.row())).map(|e| e.id);
        change(self);
        self.lay();
        if !self.held && before != self.next_id() {
            let (season, episode) = self.next_episode().unwrap_or_default();
            self.seat(season, episode);
        } else {
            let season = self.media.seasons.iter().position(|s| Some(s.season_number) == number).unwrap_or(0);
            let found = self.media.seasons.get(season).and_then(|s| s.episodes.iter().position(|e| Some(e.id) == episode));
            self.seat(season, found.unwrap_or(self.episodes.row()));
        }
        if on_all {
            self.left.set(self.media.seasons.len() + 1, 0);
        } else if self.left.row() > 0 {
            self.left.set(self.season + 1, 0);
        }
    }

    fn set_media(&mut self, mut media: Media) {
        trim_seasons(&mut media);
        self.apply(|page| {
            page.media = media;
            page.loaded = true;
        });
    }

    /// All but the title, each on its own.
    fn parts(&self, cx: &mut Cx) {
        let id = self.media.id;
        cx.spawn(
            move |c| c.get::<Vec<i64>>(&format!("/api/playback/media/{id}/watched-episodes")),
            |page: &mut Self, cx, found| match found {
                Ok(ids) => {
                    page.apply(|page| page.watched = Some(ids));
                    page.answered(cx);
                }
                Err(e) => page.unread("watched episodes", e, cx),
            },
        );
        cx.extra(
            move |c| c.get::<HashMap<i64, f32>>(&format!("/api/playback/media/{id}/episode-progress")),
            |page: &mut Self, _, found| page.progress = found,
        );
        cx.extra(
            move |c| in_row(c, id),
            |page: &mut Self, _, found| {
                page.started = found;
                page.lay();
            },
        );
        // It does not change while the page is open.
        if self.cast.is_empty() {
            cx.extra(
                move |c| Cast::read(c, id),
                |page: &mut Self, _, found| {
                    page.cast = found;
                    page.lay();
                },
            );
        }
        cx.extra(move |c| c.get::<Likes>(&format!("/api/likes/state/{id}")), |page: &mut Self, _, found| page.liked = found.media);
        cx.spawn(
            move |c| c.get::<Option<Resume>>(&format!("/api/playback/media/{id}")),
            |page: &mut Self, cx, found| match found {
                Ok(found) => {
                    page.resumed(found);
                    page.answered(cx);
                }
                Err(e) => page.unread("resume place", e, cx),
            },
        );
    }

    fn resumed(&mut self, resume: Option<Resume>) {
        self.resume_read = true;
        self.apply(|page| page.resume = resume);
    }

    fn unread(&mut self, what: &str, error: Error, cx: &mut Cx) {
        if matches!(error, Error::SignedOut) {
            return cx.cmds.push(Cmd::SignIn);
        }
        eprintln!("{what} not read: {}", redact(&format!("{error:?}")));
        self.failed = true;
        if self.asked.take().is_some() {
            cx.cmds.push(Cmd::ActionFailed);
        }
        cx.cmds.push(Cmd::Partial);
    }

    /// The episode Play starts now; `None` keeps the ask until the server has said which.
    fn ask_play(&mut self, sought: &Sought) -> Option<(usize, usize)> {
        self.asked = Some(sought.mark());
        self.due_play(sought)
    }

    fn due_play(&mut self, sought: &Sought) -> Option<(usize, usize)> {
        if self.watched.is_none() || !self.resume_read {
            return None;
        }
        // Standby forgets what was asked: nothing starts while the box sleeps.
        sought.awaits(self.asked.take()?).then(|| self.next_episode())?
    }

    fn answered(&mut self, cx: &mut Cx) {
        if cx.id == cx.top
            && let Some(at) = self.due_play(&cx.sought)
        {
            self.play(at, cx);
        }
    }

    fn seat(&mut self, season: usize, episode: usize) {
        self.season = season;
        self.episodes = Focus::new(&vec![1; self.episode_count()], Vertical::Align);
        self.episodes.set(episode, 0);
        self.season_first = scroll(self.season_first, season, SEASONS);
        self.first = scroll(self.first, self.episodes.row(), EPISODES);
    }

    fn resumes(&self) -> bool {
        let next = self.next_id();
        self.resume.as_ref().is_some_and(|r| r.position_seconds > 0.0 && r.episode_id == next)
    }

    fn seen(&self, id: i64) -> bool {
        self.watched.as_ref().is_some_and(|w| w.contains(&id))
    }

    /// What this episode's row must not show.
    fn hidden(&self, user: Option<&User>, id: i64) -> Hidden {
        spoiler::hidden(user, self.seen(id))
    }

    /// Whether "mark all" has something to do: the server leaves the specials alone.
    fn markable(&self) -> bool {
        let seasons = self.media.seasons.iter().filter(|s| s.season_number > 0);
        self.watched.is_some() && seasons.flat_map(|s| &s.episodes).any(|e| e.has_file)
    }

    /// The buttons, the seasons, then "mark all".
    fn lay(&mut self) {
        let later =
            [(TitleButton::Restart, self.resumes()), (TitleButton::Unresume, self.started), (TitleButton::Cast, !self.cast.is_empty())];
        let col = self.left.col_of(0);
        // No Play without an episode to start.
        let first = [(TitleButton::Play, self.next_episode().is_some()), (TitleButton::Like, true)];
        let first = first.into_iter().filter_map(|(button, shown)| shown.then_some(button)).collect();
        let col = self.buttons.lay(first, later, col);
        let mut lens = vec![self.buttons.len()];
        lens.resize(1 + self.media.seasons.len() + usize::from(self.markable()), 1);
        self.left.resize(&lens);
        let row = self.left.row();
        self.left.set(0, col);
        self.left.set(row, self.left.col_of(row));
    }

    /// Every episode there is to see has been.
    fn all_watched(&self) -> bool {
        self.media.seasons.iter().flat_map(|s| &s.episodes).filter(|e| e.has_file).all(|e| self.seen(e.id))
    }

    fn episode_key(&mut self, key: Key, armed: Option<Instant>, cx: &mut Cx) {
        let on_check = std::mem::take(&mut self.on_check);
        match key {
            Key::Right => self.on_check = self.watched.is_some(),
            Key::Left => self.on_episodes = on_check,
            Key::Ok if on_check => {
                self.on_check = true;
                self.toggle_episode(armed, cx);
            }
            Key::Ok => self.play((self.season, self.episodes.row()), cx),
            _ => {
                self.episodes.press(key);
                self.first = scroll(self.first, self.episodes.row(), EPISODES);
            }
        }
        if !self.on_episodes {
            self.show_season();
        }
    }

    /// The focus of the left column goes to the season on screen.
    fn show_season(&mut self) {
        self.left.set(self.season + 1, 0);
        self.season_first = scroll(self.season_first, self.season, SEASONS);
    }

    fn toggle_episode(&mut self, armed: Option<Instant>, cx: &mut Cx) {
        let episode = self.media.seasons.get(self.season).and_then(|s| s.episodes.get(self.episodes.row()));
        let Some(id) = episode.map(|e| e.id) else { return };
        let started = !self.seen(id) && self.progress.get(&id).is_some_and(|&p| p > 0.0);
        if started && !confirmed(&mut self.armed, armed) {
            return;
        }
        let path = format!("/api/playback/media/{}/toggle-watched", self.media.id);
        self.toggle(path, serde_json::json!({"episodeId": id}), cx, move |page| page.toggled(id));
    }

    /// Shown at once, so that reading it again keeps the focus where it is.
    fn toggled(&mut self, id: i64) {
        if let Some(watched) = &mut self.watched {
            match watched.iter().position(|&w| w == id) {
                Some(at) => drop(watched.swap_remove(at)),
                None => watched.push(id),
            }
        }
        self.progress.remove(&id);
        if self.resume.as_ref().is_some_and(|r| r.episode_id == Some(id)) {
            self.resume = None;
        }
    }

    fn toggle_all(&mut self, armed: Option<Instant>, cx: &mut Cx) {
        if !confirmed(&mut self.armed, armed) {
            return;
        }
        let watched = !self.all_watched();
        let path = format!("/api/playback/media/{}/toggle-series-watched", self.media.id);
        self.toggle(path, serde_json::json!({"watched": watched}), cx, move |page| {
            let ids = page.media.seasons.iter().flat_map(|s| &s.episodes).map(|e| e.id);
            page.watched = Some(if watched { ids.collect() } else { Vec::new() });
            page.progress.clear();
            page.resume = None;
        });
    }

    fn toggle(&self, path: String, body: serde_json::Value, cx: &mut Cx, done: impl FnOnce(&mut Self) + Send + 'static) {
        cx.change("POST", path, body, move |page: &mut Self, cx, answer| match answer {
            Ok(()) => {
                page.held = true;
                page.apply(done);
                page.load(cx);
            }
            Err(Error::SignedOut) => cx.cmds.push(Cmd::SignIn),
            Err(_) => cx.cmds.push(Cmd::ActionFailed),
        });
    }

    fn play(&self, (season, episode): (usize, usize), cx: &mut Cx) {
        let Some(episode) = self.media.seasons.get(season).and_then(|s| s.episodes.get(episode)) else { return };
        cx.cmds.push(if episode.has_file {
            Cmd::Play(Target { media: self.media.id, episode: Some(episode.id) })
        } else {
            Cmd::Unavailable
        });
    }

    fn play_next(&mut self, cx: &mut Cx) {
        if let Some(at) = self.ask_play(&cx.sought) {
            self.play(at, cx);
        } else if std::mem::take(&mut self.failed) {
            self.parts(cx);
        }
    }

    fn button(&mut self, cx: &mut Cx) {
        match self.buttons.get(self.left.col()) {
            Some(TitleButton::Play) => self.play_next(cx),
            Some(TitleButton::Restart) => {
                cx.cmds.extend(self.next_id().map(|id| Cmd::Restart(Target { media: self.media.id, episode: Some(id) })));
            }
            Some(TitleButton::Unresume) => {
                self.leaving = true;
                cx.cmds.push(Cmd::AskUnresume { name: self.media.title.clone(), series: true });
            }
            Some(TitleButton::Cast) => self.cast.open(cx),
            Some(TitleButton::Like) if self.loaded => {
                let method = if self.liked { "DELETE" } else { "POST" };
                let body = serde_json::json!({"mediaId": self.media.id});
                cx.act(method, "/api/likes".into(), body, |page: &mut Self, _| page.liked = !page.liked);
            }
            _ => {}
        }
    }
}

impl Page for SeriesPage {
    fn screen(&self) -> Screen {
        Screen::Series
    }

    fn load(&mut self, cx: &mut Cx) {
        let id = self.media.id;
        let media = move |c: &Client| c.get::<Media>(&format!("/api/media/{id}"));
        let done = |page: &mut Self, cx: &mut Cx, media| {
            let first = !page.loaded;
            page.set_media(media);
            if first {
                page.parts(cx);
            }
        };
        if self.loaded {
            cx.extra(media, done);
            self.parts(cx);
        } else {
            cx.fetch(media, done);
        }
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.held = false;
            self.load(cx);
        }
    }

    fn plays(&self) -> bool {
        self.next_episode().is_some()
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let armed = self.armed.take();
        self.held |= self.loaded;
        self.leaving = false;
        // Moving on takes back a Play still waiting.
        self.asked = None;
        let seasons = self.media.seasons.len();
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::PlayPause => self.play_next(cx),
            _ if self.on_episodes => self.episode_key(key, armed, cx),
            Key::Ok if self.left.row() == 0 => self.button(cx),
            Key::Ok if self.left.row() > seasons => self.toggle_all(armed, cx),
            // From the buttons to the season on screen, not to the first.
            Key::Down if self.left.row() == 0 && seasons > 0 => self.show_season(),
            _ => {
                if key == Key::Ok || (key == Key::Right && !self.left.press(key)) {
                    self.on_episodes = self.episode_count() > 0;
                } else if key != Key::Right {
                    self.left.press(key);
                    if let Some(season) = self.left.row().checked_sub(1).filter(|&s| s < seasons) {
                        self.select_season(season);
                    }
                    self.season_first = scroll(self.season_first, self.left.row().saturating_sub(1), SEASONS);
                }
            }
        }
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        if std::mem::take(&mut self.leaving) {
            return unresume(cx, self.media.id, |page: &mut Self, _| {
                page.started = false;
                page.lay();
            });
        }
        self.cast.chosen(index, cx);
    }

    fn picture(&self, size: (f32, f32)) -> Option<Spec> {
        draw::behind(&self.media, size)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<SeriesData>();
        let left = !self.on_episodes && cx.focused;
        data.set_meta(draw::meta(&mut cx.images, &self.media, false, false));
        data.set_loaded(self.loaded);
        data.set_empty(self.episode_count() == 0);
        data.set_button(if left && self.left.row() == 0 { self.left.col() as i32 } else { -1 });
        let seasons = self.media.seasons.iter().enumerate().map(|(i, season)| SeasonRow {
            number: season.season_number,
            count: season.episodes.len() as i32,
            watched: season.episodes.iter().filter(|e| self.seen(e.id)).count() as i32,
            index: i as i32,
            selected: i == self.season,
            focused: left && self.left.row() == i + 1,
        });
        sync(&self.season_rows, seasons.collect());
        let episodes = self.media.seasons.get(self.season).map_or(&[][..], |s| &s.episodes);
        let start = self.first.saturating_sub(1);
        let user = cx.client.user();
        let rows = slots(start, episodes.len(), SLOTS).into_iter().map(|index| {
            let Some((i, episode)) = index.and_then(|i| Some((i, episodes.get(i)?))) else { return EpisodeRow::default() };
            let watched = self.seen(episode.id);
            let hidden = self.hidden(user.as_ref(), episode.id);
            // Not asked for at all: a picture half drawn is a spoiler too.
            let still = episode.still_url.as_deref().filter(|_| !hidden.still).map(|u| Spec::new(u, 304, 171, Fit::Cover(12)));
            EpisodeRow {
                number: episode.episode_number,
                title: episode.title.as_deref().filter(|_| !hidden.title).unwrap_or_default().into(),
                overview: episode.overview.as_deref().filter(|_| !hidden.overview).unwrap_or_default().into(),
                image: draw::ready(&mut cx.images, still).0,
                minutes: episode.runtime.unwrap_or(0),
                progress: if watched { 0.0 } else { self.progress.get(&episode.id).map_or(0.0, |p| p / 100.0) },
                watched,
                available: episode.has_file,
                focused: self.on_episodes && cx.focused && i == self.episodes.row(),
                on_check: self.on_check && self.on_episodes && i == self.episodes.row(),
                confirm: self.armed.is_some(),
                index: i as i32,
                shown: true,
            }
        });
        sync(&self.episode_rows, rows.collect());
        data.set_seasons(self.season_rows.clone().into());
        data.set_episodes(self.episode_rows.clone().into());
        data.set_season_first(self.season_first as i32);
        data.set_first(self.first as i32);
        data.set_liked(self.liked);
        data.set_playable(self.buttons.at(TitleButton::Play) >= 0);
        data.set_like_button(self.buttons.at(TitleButton::Like));
        data.set_restart_button(self.buttons.at(TitleButton::Restart));
        data.set_cast_button(self.buttons.at(TitleButton::Cast));
        data.set_unresume_button(self.buttons.at(TitleButton::Unresume));
        data.set_all_shown(self.markable());
        let all = left && self.left.row() > self.media.seasons.len();
        data.set_all_focused(all);
        data.set_all_watched(self.markable() && self.all_watched());
        data.set_all_confirm(all && self.armed.is_some());
        let next = self.next_episode().and_then(|(s, e)| self.media.seasons.get(s)?.episodes.get(e));
        data.set_resume_episode(next.map_or(1, |e| e.episode_number));
        let season = self.next_episode().and_then(|(s, _)| self.media.seasons.get(s));
        data.set_resume_season(season.map_or(0, |s| s.season_number));
        let resume = self.resume.as_ref().filter(|r| next.is_some_and(|e| Some(e.id) == r.episode_id));
        data.set_resume_seconds(resume.map_or(0, |r| r.position_seconds as i32));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media() -> Media {
        let seasons = serde_json::json!([
            {"seasonNumber": 1, "episodes": [{"id": 1, "episodeNumber": 1, "hasFile": true}]},
            {"seasonNumber": 2, "episodes": [{"id": 2, "episodeNumber": 1, "hasFile": true}, {"id": 3, "episodeNumber": 2, "hasFile": true}]},
        ]);
        serde_json::from_value(serde_json::json!({"id": 7, "title": "Show", "type": "series", "seasons": seasons})).unwrap()
    }

    fn read(watched: Vec<i64>) -> SeriesPage {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media());
        page.apply(|page| page.watched = Some(watched));
        page
    }

    #[test]
    fn an_episode_is_hidden_until_it_is_known_to_be_seen() {
        let asks = serde_json::from_value::<User>(serde_json::json!({"id": 1, "username": "a", "hideSpoilers": true})).unwrap();
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media());
        assert!(page.hidden(Some(&asks), 1).title, "not known yet");
        let page = read(vec![1]);
        assert_eq!(page.hidden(Some(&asks), 1), Hidden::default());
        assert!(page.hidden(Some(&asks), 2).still);
        assert_eq!(page.hidden(Some(&User::default()), 2), Hidden::default());
    }

    #[test]
    fn the_focus_goes_to_the_next_episode_until_it_is_held() {
        let mut page = read(vec![1]);
        assert_eq!((page.season, page.episodes.row()), (1, 0));
        page.apply(|page| page.watched = Some(vec![1, 2]));
        assert_eq!((page.season, page.episodes.row()), (1, 1));
        page.held = true;
        page.apply(|page| page.toggled(1));
        assert_eq!((page.season, page.episodes.row()), (1, 1), "stays on the episode");
    }

    #[test]
    fn mark_all_keeps_the_focus() {
        let mut page = read(vec![]);
        page.left.set(3, 0);
        page.apply(|page| page.watched = Some(vec![1, 2, 3]));
        assert_eq!(page.left.row(), 3);
    }

    #[test]
    fn play_before_the_place_is_known_waits_for_it() {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media());
        let mut sought = Sought::default();
        assert_eq!(page.ask_play(&sought), None);
        page.apply(|page| page.watched = Some(vec![1]));
        assert_eq!(page.due_play(&sought), None, "the resume place is still out");
        page.resumed(Some(serde_json::from_value(serde_json::json!({"episodeId": 3, "positionSeconds": 60.0})).unwrap()));
        assert_eq!(page.due_play(&sought), Some((1, 1)));
        assert_eq!(page.due_play(&sought), None, "once");

        page.resume_read = false;
        assert_eq!(page.ask_play(&sought), None);
        sought.forget();
        page.resume_read = true;
        assert_eq!(page.due_play(&sought), None, "standby came first");
    }

    #[test]
    fn nothing_is_marked_before_the_watched_ones_are_known() {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(media());
        assert!(!page.markable());
    }

    #[test]
    fn a_series_without_episodes_has_no_play() {
        let mut page = SeriesPage::new(Media::default());
        page.set_media(serde_json::from_value(serde_json::json!({"id": 7, "title": "Show", "type": "series"})).unwrap());
        assert_eq!((page.buttons.at(TitleButton::Play), page.buttons.at(TitleButton::Like)), (-1, 0));
        assert_eq!((page.left.row(), page.left.col()), (0, 0));
    }

    #[test]
    fn a_show_in_continue_watching_can_leave_it() {
        let mut page = read(vec![]);
        assert_eq!(page.buttons.at(TitleButton::Unresume), -1);
        page.started = true;
        page.lay();
        assert_eq!(page.buttons.at(TitleButton::Unresume), 2);
        page.left.set(0, 2);
        page.started = false;
        page.lay();
        assert_eq!((page.left.row(), page.left.col()), (0, 0));
    }
}
