use std::collections::HashMap;
use std::rc::Rc;

use fliks_core::api::{Client, Result};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Likes, Media, Resume};
use slint::{ComponentHandle, VecModel};

use super::player::Target;
use super::{Cmd, Cx, Page};
use crate::draw::{self, scroll, slots, sync};
use crate::images::{Fit, Spec};
use crate::{AppWindow, EpisodeRow, Screen, SeasonRow, SeriesData};

const SLOTS: usize = 8;
const SEASONS: usize = 7;
const EPISODES: usize = 4;

pub struct SeriesPage {
    media: Media,
    watched: Vec<i64>,
    progress: HashMap<i64, f32>,
    liked: bool,
    resume: Option<Resume>,
    season: usize,
    /// Row 0: the two buttons, then one row per season.
    left: Focus,
    episodes: Focus,
    on_episodes: bool,
    season_first: usize,
    first: usize,
    loaded: bool,
    season_rows: Rc<VecModel<SeasonRow>>,
    episode_rows: Rc<VecModel<EpisodeRow>>,
}

struct Loaded {
    media: Media,
    watched: Vec<i64>,
    progress: HashMap<i64, f32>,
    liked: bool,
    resume: Option<Resume>,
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
            watched: Vec::new(),
            progress: HashMap::new(),
            liked: false,
            resume: None,
            season: 0,
            left: Focus::new(&[2], Vertical::Remember),
            episodes: Focus::new(&[], Vertical::Align),
            on_episodes: false,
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
            .or_else(|| all().find(|(_, _, ep)| ep.has_file && !self.watched.contains(&ep.id)))
            .or_else(|| all().next())
            .map(|(s, e, _)| (s, e))
    }

    fn set(&mut self, data: Loaded) {
        let mut media = data.media;
        trim_seasons(&mut media);
        self.media = media;
        self.watched = data.watched;
        self.progress = data.progress;
        self.liked = data.liked;
        self.resume = data.resume;
        let (season, episode) = self.next_episode().unwrap_or_default();
        let mut lens = vec![2];
        lens.resize(1 + self.media.seasons.len(), 1);
        self.left.resize(&lens);
        self.season = season;
        self.episodes = Focus::new(&vec![1; self.episode_count()], Vertical::Align);
        self.episodes.set(episode, 0);
        self.season_first = scroll(0, season, SEASONS);
        self.first = scroll(0, episode, EPISODES);
        self.loaded = true;
    }

    fn episode_key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Left => self.on_episodes = false,
            Key::Ok => self.play((self.season, self.episodes.row()), cx),
            _ => {
                self.episodes.press(key);
                self.first = scroll(self.first, self.episodes.row(), EPISODES);
            }
        }
    }

    fn play(&self, (season, episode): (usize, usize), cx: &mut Cx) {
        let found = self.media.seasons.get(season).and_then(|s| s.episodes.get(episode));
        if let Some(episode) = found.filter(|e| e.has_file) {
            cx.cmds.push(Cmd::Play(Target { media: self.media.id, episode: Some(episode.id) }));
        }
    }

    fn play_next(&self, cx: &mut Cx) {
        if let Some(at) = self.next_episode() {
            self.play(at, cx);
        }
    }

    fn button(&mut self, cx: &mut Cx) {
        if self.left.col() == 0 {
            self.play_next(cx);
        } else if self.loaded {
            let method = if self.liked { "DELETE" } else { "POST" };
            let body = serde_json::json!({"mediaId": self.media.id});
            cx.act(method, "/api/likes".into(), body, |page: &mut Self, _| page.liked = !page.liked);
        }
    }
}

impl Page for SeriesPage {
    fn screen(&self) -> Screen {
        Screen::Series
    }

    fn load(&mut self, cx: &mut Cx) {
        let id = self.media.id;
        cx.fetch(move |c| load(c, id), |page: &mut Self, _, data| page.set(data));
    }

    fn returned(&mut self, changed: bool, cx: &mut Cx) {
        if changed {
            self.load(cx);
        }
    }

    fn plays(&self) -> bool {
        self.next_episode().is_some()
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::PlayPause => self.play_next(cx),
            _ if self.on_episodes => self.episode_key(key, cx),
            Key::Ok if self.left.row() == 0 => self.button(cx),
            _ => {
                if key == Key::Ok || (key == Key::Right && !self.left.press(key)) {
                    self.on_episodes = self.episode_count() > 0;
                } else if key != Key::Right {
                    self.left.press(key);
                    if let Some(season) = self.left.row().checked_sub(1) {
                        self.select_season(season);
                        self.season_first = scroll(self.season_first, season, SEASONS);
                    }
                }
            }
        }
    }

    fn picture(&self, size: (f32, f32)) -> Option<Spec> {
        draw::behind(&self.media, size)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<SeriesData>();
        let left = !self.on_episodes && cx.focused;
        data.set_meta(draw::meta(&mut cx.images, &self.media));
        data.set_loaded(self.loaded);
        data.set_button(if left && self.left.row() == 0 { self.left.col() as i32 } else { -1 });
        let seasons = self.media.seasons.iter().enumerate().map(|(i, season)| SeasonRow {
            number: season.season_number,
            count: season.episodes.len() as i32,
            watched: season.episodes.iter().filter(|e| self.watched.contains(&e.id)).count() as i32,
            index: i as i32,
            selected: i == self.season,
            focused: left && self.left.row() == i + 1,
        });
        sync(&self.season_rows, seasons.collect());
        let episodes = self.media.seasons.get(self.season).map_or(&[][..], |s| &s.episodes);
        let start = self.first.saturating_sub(1);
        let rows = slots(start, episodes.len(), SLOTS).into_iter().map(|index| {
            let Some((i, episode)) = index.and_then(|i| Some((i, episodes.get(i)?))) else { return EpisodeRow::default() };
            let watched = self.watched.contains(&episode.id);
            let still = episode.still_url.as_deref().map(|u| Spec::new(u, 304, 171, Fit::Cover(12)));
            EpisodeRow {
                number: episode.episode_number,
                title: episode.title.as_deref().unwrap_or_default().into(),
                overview: episode.overview.as_deref().unwrap_or_default().into(),
                image: draw::ready(&mut cx.images, still).0,
                minutes: episode.runtime.unwrap_or(0),
                progress: if watched { 0.0 } else { self.progress.get(&episode.id).map_or(0.0, |p| p / 100.0) },
                watched,
                available: episode.has_file,
                focused: self.on_episodes && cx.focused && i == self.episodes.row(),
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
        let next = self.next_episode().and_then(|(s, e)| self.media.seasons.get(s)?.episodes.get(e));
        data.set_resume_episode(next.map_or(1, |e| e.episode_number));
        let resume = self.resume.as_ref().filter(|r| next.is_some_and(|e| Some(e.id) == r.episode_id));
        data.set_resume_seconds(resume.map_or(0, |r| r.position_seconds as i32));
    }
}

fn load(c: &Client, id: i64) -> Result<Loaded> {
    Ok(Loaded {
        media: c.get(&format!("/api/media/{id}"))?,
        watched: c.get(&format!("/api/playback/media/{id}/watched-episodes"))?,
        progress: c.get(&format!("/api/playback/media/{id}/episode-progress"))?,
        liked: c.get::<Likes>(&format!("/api/likes/state/{id}"))?.media,
        resume: c.get(&format!("/api/playback/media/{id}"))?,
    })
}
