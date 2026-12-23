use std::rc::Rc;

use fliks_core::api::{Client, Result};
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Likes, List, Media, Resume};
use slint::{ComponentHandle, VecModel};

use super::player::Target;
use super::{Cmd, Cx, Page, title};
use crate::draw::{self, near, scroll, sync};
use crate::images::{Shade, Spec};
use crate::{AppWindow, Card, FilmData, Screen};

pub struct FilmPage {
    media: Media,
    similar: Vec<Media>,
    liked: bool,
    watched: bool,
    resume: Option<Resume>,
    /// Row 0: the three buttons, row 1: similar films.
    focus: Focus,
    first: usize,
    loaded: bool,
    cards: Rc<VecModel<Card>>,
}

struct Loaded {
    media: Media,
    similar: Vec<Media>,
    liked: bool,
    watched: bool,
    resume: Option<Resume>,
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
            first: 0,
            loaded: false,
            cards: Rc::default(),
        }
    }

    fn set(&mut self, data: Loaded) {
        self.focus.resize(&[3, data.similar.len()]);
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
                self.focus.press(key);
                if self.focus.row() == 1 {
                    self.first = scroll(self.first, self.focus.col(), cx.across(192.0, 194.0, 25.0));
                }
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) -> Option<Spec> {
        let data = window.global::<FilmData>();
        let (row, col) = (self.focus.row(), self.focus.col());
        data.set_meta(draw::meta(&mut cx.images, &self.media));
        data.set_button(if row == 0 && cx.focused { col as i32 } else { -1 });
        let visible = cx.across(192.0, 194.0, 25.0);
        let cards = self.similar.iter().enumerate().map(|(c, m)| {
            let focused = row == 1 && c == col && cx.focused;
            draw::poster(&mut cx.images, m, c, near(c, self.first, visible), 194, focused)
        });
        sync(&self.cards, cards.collect());
        data.set_similar(self.cards.clone().into());
        data.set_first(self.first as i32);
        data.set_liked(self.liked);
        data.set_watched(self.watched);
        data.set_resume_seconds(self.resume.as_ref().map_or(0.0, |r| r.position_seconds) as i32);
        draw::backdrop(&self.media, Shade::Film, cx.size())
    }
}

fn load(c: &Client, id: i64) -> Result<Loaded> {
    Ok(Loaded {
        media: c.get(&format!("/api/media/{id}"))?,
        similar: c.get::<List<Media>>(&format!("/api/media/{id}/similar"))?.0.into_iter().filter(|m| m.kind.supported()).collect(),
        liked: c.get::<Likes>(&format!("/api/likes/state/{id}"))?.media,
        watched: c.get::<Vec<i64>>("/api/playback/watched-ids")?.contains(&id),
        resume: c.get(&format!("/api/playback/media/{id}"))?,
    })
}
