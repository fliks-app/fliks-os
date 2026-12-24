use fliks_core::api::{Client, Result};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Credit, Likes, List, Media, Resume};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::player::Target;
use super::{Cmd, Cx, Page, title};
use crate::draw;
use crate::images::Spec;
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, FilmData, Screen};

/// How far the page moves up for what is written under a similar film.
const RAISED: f32 = 120.0;

pub struct FilmPage {
    media: Media,
    similar: Vec<Media>,
    liked: bool,
    watched: bool,
    resume: Option<Resume>,
    /// Row 0: the three buttons, row 1: similar films.
    focus: Focus,
    follow: Follow,
    shelf: Shelf,
    credits: Credits,
    tags: ModelRc<SharedString>,
    loaded: bool,
}

/// Names, separated by commas.
#[derive(Default)]
struct Credits {
    cast: SharedString,
    directors: SharedString,
}

struct Loaded {
    media: Media,
    similar: Vec<Media>,
    liked: bool,
    watched: bool,
    resume: Option<Resume>,
    credits: (String, String),
    tags: Vec<String>,
}

impl FilmPage {
    pub fn new(media: Media) -> Self {
        Self {
            media,
            similar: Vec::new(),
            liked: false,
            watched: false,
            resume: None,
            focus: Focus::new(&[3, 0], Vertical::Remember),
            follow: Follow::default(),
            shelf: Shelf::default(),
            credits: Credits::default(),
            tags: ModelRc::default(),
            loaded: false,
        }
    }

    fn set(&mut self, data: Loaded) {
        self.focus.resize(&[3, data.similar.len()]);
        let tags: Vec<SharedString> = data.tags.into_iter().map(Into::into).collect();
        self.tags = ModelRc::new(VecModel::from(tags));
        self.credits = Credits { cast: data.credits.0.into(), directors: data.credits.1.into() };
        self.media = data.media;
        self.similar = data.similar;
        self.liked = data.liked;
        self.watched = data.watched;
        self.resume = data.resume;
        self.loaded = true;
    }

    fn button(&mut self, cx: &mut Cx) {
        let id = self.media.id;
        match self.focus.col() {
            0 => cx.cmds.push(Cmd::Play(Target { media: id, episode: None })),
            _ if !self.loaded => {}
            1 => {
                let method = if self.liked { "DELETE" } else { "POST" };
                cx.act(method, "/api/likes".into(), serde_json::json!({"mediaId": id}), |page: &mut Self, _| page.liked = !page.liked);
            }
            _ => {
                let path = format!("/api/playback/media/{id}/toggle-watched");
                cx.act("POST", path, serde_json::json!({"episodeId": null}), |page: &mut Self, cx| {
                    page.watched = !page.watched;
                    cx.cmds.push(Cmd::Changed);
                    // The server resets the position.
                    page.load(cx);
                });
            }
        }
    }
}

impl Page for FilmPage {
    fn screen(&self) -> Screen {
        Screen::Film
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
        true
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::PlayPause => cx.cmds.push(Cmd::Play(Target { media: self.media.id, episode: None })),
            Key::Ok if self.focus.row() == 1 => {
                if let Some(media) = self.similar.get(self.focus.col()) {
                    cx.cmds.push(Cmd::Open(title(media.clone())));
                }
            }
            Key::Ok => self.button(cx),
            _ => {
                if self.focus.press(key) && self.focus.row() == 1 {
                    self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
                }
            }
        }
    }

    fn picture(&self, size: (f32, f32)) -> Option<Spec> {
        draw::backdrop(&self.media, size)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<FilmData>();
        let on_similar = self.focus.row() == 1;
        data.set_meta(draw::meta(&mut cx.images, &self.media));
        data.set_button(if !on_similar && cx.focused { self.focus.col() as i32 } else { -1 });
        let size = cx.size();
        let items = self.similar.iter().map(|media| Shown { media, resume: None });
        let follow = (on_similar && cx.focused).then_some(&self.follow);
        self.shelf.draw(&mut cx.images, items, self.focus.col_of(1), follow, true, size);
        data.set_raised(if on_similar { RAISED } else { 0.0 });
        data.set_similar(self.shelf.cards.clone().into());
        data.set_scroll(self.shelf.scroll);
        data.set_caption(self.shelf.caption.clone());
        data.set_tags(self.tags.clone());
        data.set_cast(self.credits.cast.clone());
        data.set_directors(self.credits.directors.clone());
        data.set_liked(self.liked);
        data.set_watched(self.watched);
        data.set_resume_seconds(self.resume.as_ref().map_or(0.0, |r| r.position_seconds) as i32);
    }
}

fn load(c: &Client, id: i64) -> Result<Loaded> {
    let media: Media = c.get(&format!("/api/media/{id}"))?;
    Ok(Loaded {
        tags: media.tags(),
        media,
        similar: c.get::<List<Media>>(&format!("/api/media/{id}/similar"))?.0.into_iter().filter(|m| m.kind.supported()).collect(),
        liked: c.get::<Likes>(&format!("/api/likes/state/{id}"))?.media,
        watched: c.get::<Vec<i64>>("/api/playback/watched-ids")?.contains(&id),
        resume: c.get(&format!("/api/playback/media/{id}"))?,
        // Nice to have: the page does without.
        credits: credits(c, id).unwrap_or_default(),
    })
}

/// Who plays in it, who directed it.
fn credits(c: &Client, id: i64) -> Result<(String, String)> {
    let cast = c.get::<List<Credit>>(&format!("/api/media/{id}/cast"))?.0;
    let crew = c.get::<List<Credit>>(&format!("/api/media/{id}/crew"))?.0;
    let directors = crew.iter().filter(|p| p.job.as_deref().is_some_and(|j| j.eq_ignore_ascii_case("director")));
    Ok((names(cast.iter(), 3), names(directors, 2)))
}

fn names<'a>(credits: impl Iterator<Item = &'a Credit>, count: usize) -> String {
    credits.take(count).map(|c| c.person.name.as_str()).collect::<Vec<_>>().join(", ")
}
