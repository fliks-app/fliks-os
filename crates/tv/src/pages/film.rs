use std::time::Instant;

use fliks_core::api::Client;
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Credit, Likes, List, Media, Resume};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::cast::Cast;
use super::player::Target;
use super::{Cmd, Cx, Page, confirmed, title};
use crate::draw;
use crate::images::Spec;
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, FilmData, Screen};

/// How far the page moves up for what is written under a similar film.
const RAISED: f32 = 120.0;

pub struct FilmPage {
    media: Media,
    similar: Vec<Media>,
    /// `None` until the server says: a blind toggle could undo the wrong thing.
    liked: Option<bool>,
    watched: Option<bool>,
    resume: Option<Resume>,
    /// OK was pressed once on a toggle that would lose the position.
    armed: Option<Instant>,
    /// Row 0: the buttons, row 1: similar films.
    focus: Focus,
    follow: Follow,
    shelf: Shelf,
    credits: Credits,
    cast: Cast,
    /// "From the start" is among the buttons.
    restart: bool,
    tags: ModelRc<SharedString>,
    loaded: bool,
}

/// Names, separated by commas.
#[derive(Default)]
struct Credits {
    cast: SharedString,
    directors: SharedString,
}

impl FilmPage {
    pub fn new(media: Media) -> Self {
        Self {
            media,
            similar: Vec::new(),
            liked: None,
            watched: None,
            resume: None,
            armed: None,
            focus: Focus::new(&[3, 0], Vertical::Remember),
            follow: Follow::default(),
            shelf: Shelf::default(),
            credits: Credits::default(),
            cast: Cast::default(),
            restart: false,
            tags: ModelRc::default(),
            loaded: false,
        }
    }

    fn set_media(&mut self, media: Media) {
        let tags: Vec<SharedString> = media.tags().into_iter().map(Into::into).collect();
        self.tags = ModelRc::new(VecModel::from(tags));
        self.media = media;
        self.loaded = true;
    }

    fn resumes(&self) -> bool {
        self.resume.as_ref().is_some_and(|r| r.position_seconds > 0.0)
    }

    /// Play, like, watched, "from the start" once there is a place to leave, the cast once known.
    fn lay(&mut self) {
        let col = self.focus.col_of(0);
        let (on_cast, gone) = (col == self.cast_at(), self.restart && !self.resumes() && col == 3);
        self.restart = self.resumes();
        self.focus.resize(&[3 + usize::from(self.restart) + usize::from(!self.cast.is_empty()), self.similar.len()]);
        // The focus stays on the cast; a button that goes leaves it to Play, not to the toggle beside.
        if on_cast || gone {
            let row = self.focus.row();
            self.focus.set(0, if on_cast { self.cast_at() } else { 0 });
            self.focus.set(row, self.focus.col_of(row));
        }
    }

    /// The cast comes last: what arrives late moves no other button.
    fn cast_at(&self) -> usize {
        3 + usize::from(self.restart)
    }

    fn button(&mut self, armed: Option<Instant>, cx: &mut Cx) {
        let id = self.media.id;
        match self.focus.col() {
            0 => cx.cmds.push(Cmd::Play(Target { media: id, episode: None })),
            3 if self.restart => cx.cmds.push(Cmd::Restart(Target { media: id, episode: None })),
            3.. => self.cast.open(cx),
            1 => {
                let Some(liked) = self.liked else {
                    cx.cmds.push(Cmd::ActionFailed);
                    return self.ask_liked(cx);
                };
                let method = if liked { "DELETE" } else { "POST" };
                let body = serde_json::json!({"mediaId": id});
                cx.act(method, "/api/likes".into(), body, |page: &mut Self, cx| {
                    page.liked = page.liked.map(|l| !l);
                    cx.cmds.push(Cmd::Changed);
                });
            }
            _ if self.watched.is_none() => {
                cx.cmds.push(Cmd::ActionFailed);
                self.ask_watched(cx);
            }
            // Marking as watched forgets where it was left: asked twice.
            _ if self.watched == Some(false) && self.resumes() && !confirmed(&mut self.armed, armed) => {}
            _ => {
                let path = format!("/api/playback/media/{id}/toggle-watched");
                cx.act("POST", path, serde_json::json!({"episodeId": null}), |page: &mut Self, cx| {
                    page.watched = page.watched.map(|w| !w);
                    cx.cmds.push(Cmd::Changed);
                    // The server resets the position.
                    page.load(cx);
                });
            }
        }
    }

    fn ask_liked(&self, cx: &mut Cx) {
        let id = self.media.id;
        cx.extra(move |c| c.get::<Likes>(&format!("/api/likes/state/{id}")), |page: &mut Self, _, found| page.liked = Some(found.media));
    }

    fn ask_watched(&self, cx: &mut Cx) {
        let id = self.media.id;
        cx.extra(
            |c| c.get::<Vec<i64>>("/api/playback/watched-ids"),
            move |page: &mut Self, _, found| page.watched = Some(found.contains(&id)),
        );
    }

    /// All but the title, each on its own.
    fn parts(&self, cx: &mut Cx) {
        let id = self.media.id;
        cx.extra(
            move |c| c.get::<List<Media>>(&format!("/api/media/{id}/similar")),
            |page: &mut Self, _, found| {
                page.similar = found.0.into_iter().filter(|m| m.kind.supported()).collect();
                page.lay();
            },
        );
        self.ask_liked(cx);
        self.ask_watched(cx);
        cx.extra(
            move |c| c.get::<Option<Resume>>(&format!("/api/playback/media/{id}")),
            |page: &mut Self, _, found| {
                page.resume = found;
                page.lay();
            },
        );
        cx.extra(
            move |c| Cast::read(c, id),
            |page: &mut Self, _, found| {
                page.credits = Credits { cast: names(found.cast.iter(), 3).into(), directors: names(found.directors.iter(), 2).into() };
                page.cast = found;
                page.lay();
            },
        );
    }
}

impl Page for FilmPage {
    fn screen(&self) -> Screen {
        Screen::Film
    }

    /// Only the title can fail the page; the rest is asked once it has answered.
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
            self.load(cx);
        }
    }

    fn plays(&self) -> bool {
        true
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let armed = self.armed.take();
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::PlayPause => cx.cmds.push(Cmd::Play(Target { media: self.media.id, episode: None })),
            Key::Ok if self.focus.row() == 1 => {
                if let Some(media) = self.similar.get(self.focus.col()) {
                    cx.cmds.push(Cmd::Open(title(media.clone())));
                }
            }
            Key::Ok => self.button(armed, cx),
            _ => {
                if self.focus.press(key) && self.focus.row() == 1 {
                    self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
                }
            }
        }
    }

    fn chosen(&mut self, index: usize, cx: &mut Cx) {
        self.cast.chosen(index, cx);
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
        data.set_cast_button(if self.cast.is_empty() { -1 } else { self.cast_at() as i32 });
        data.set_directors(self.credits.directors.clone());
        data.set_liked(self.liked == Some(true));
        data.set_watched(self.watched == Some(true));
        data.set_confirm(self.armed.is_some());
        data.set_resume_seconds(self.resume.as_ref().map_or(0.0, |r| r.position_seconds) as i32);
    }
}

fn names<'a>(credits: impl Iterator<Item = &'a Credit>, count: usize) -> String {
    credits.take(count).map(|c| c.person.name.as_str()).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_takes_the_focus_of_a_button_that_goes() {
        let mut page = FilmPage::new(Media::default());
        page.resume = Some(Resume { episode_id: None, position_seconds: 10.0, duration_seconds: 100.0 });
        page.lay();
        page.focus.set(0, 3);
        page.resume = None;
        page.lay();
        assert_eq!((page.focus.row(), page.focus.col()), (0, 0));
    }

    #[test]
    fn the_focus_stays_on_the_cast_when_from_the_start_arrives() {
        let mut page = FilmPage::new(Media::default());
        page.cast.cast = vec![serde_json::from_value(serde_json::json!({"person": {"name": "n"}})).unwrap()];
        page.lay();
        page.focus.set(0, 3);
        page.resume = Some(Resume { episode_id: None, position_seconds: 10.0, duration_seconds: 100.0 });
        page.lay();
        assert_eq!(page.focus.col(), 4);
        page.resume = None;
        page.lay();
        assert_eq!(page.focus.col(), 3);
    }
}
