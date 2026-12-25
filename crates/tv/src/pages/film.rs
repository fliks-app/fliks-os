use std::time::Instant;

use fliks_core::api::Client;
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::models::{Credit, Likes, List, Media, Resume};
use fliks_core::spoiler;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::cast::Cast;
use super::player::Target;
use super::title_buttons::{Buttons, TitleButton, in_row, unresume};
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
    buttons: Buttons,
    /// In "Continue watching".
    started: bool,
    /// The dialog that asks before it leaves that row is up.
    leaving: bool,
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
            buttons: Buttons::new(&[TitleButton::Play, TitleButton::Like, TitleButton::Watched]),
            started: false,
            leaving: false,
            tags: ModelRc::default(),
            loaded: false,
        }
    }

    fn set_media(&mut self, media: Media) {
        let tags: Vec<SharedString> = media.tags().into_iter().map(Into::into).collect();
        self.tags = ModelRc::new(VecModel::from(tags));
        self.media = media;
        self.loaded = true;
        self.lay();
    }

    /// The list's data opens the page: only the title's own answer says there is no file.
    fn playable(&self) -> bool {
        !self.loaded || !self.media.files.is_empty()
    }

    fn resumes(&self) -> bool {
        self.playable() && self.resume.as_ref().is_some_and(|r| r.position_seconds > 0.0)
    }

    /// Play, like, watched, then what is known later: the cast comes last.
    fn lay(&mut self) {
        let later =
            [(TitleButton::Restart, self.resumes()), (TitleButton::Unresume, self.started), (TitleButton::Cast, !self.cast.is_empty())];
        let col = self.focus.col_of(0);
        let mut first = vec![TitleButton::Like, TitleButton::Watched];
        if self.playable() {
            first.insert(0, TitleButton::Play);
        }
        let col = self.buttons.lay(first, later, col);
        self.focus.resize(&[self.buttons.len(), self.similar.len()]);
        let row = self.focus.row();
        self.focus.set(0, col);
        self.focus.set(row, self.focus.col_of(row));
    }

    fn button(&mut self, armed: Option<Instant>, cx: &mut Cx) {
        let id = self.media.id;
        match self.buttons.get(self.focus.col()) {
            None => {}
            Some(TitleButton::Play) => cx.cmds.push(Cmd::Play(Target { media: id, episode: None })),
            Some(TitleButton::Restart) => cx.cmds.push(Cmd::Restart(Target { media: id, episode: None })),
            Some(TitleButton::Cast) => self.cast.open(cx),
            Some(TitleButton::Unresume) => {
                self.leaving = true;
                cx.cmds.push(Cmd::AskUnresume { name: self.media.title.clone(), series: false });
            }
            Some(TitleButton::Like) => {
                let Some(liked) = self.liked else {
                    cx.cmds.push(Cmd::ActionFailed);
                    return self.ask_liked(cx);
                };
                cx.like(id, !liked, |page: &mut Self| page.liked.get_or_insert_default());
            }
            Some(TitleButton::Watched) if self.watched.is_none() => {
                cx.cmds.push(Cmd::ActionFailed);
                self.ask_watched(cx);
            }
            // Marking as watched forgets where it was left: asked twice.
            Some(TitleButton::Watched) if self.watched == Some(false) && self.resumes() && !confirmed(&mut self.armed, armed) => {}
            Some(TitleButton::Watched) => {
                let path = format!("/api/playback/media/{id}/toggle-watched");
                cx.act("POST", path, serde_json::json!({"episodeId": null}), |page: &mut Self, cx| {
                    page.watched = page.watched.map(|w| !w);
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
            move |c| in_row(c, id),
            |page: &mut Self, _, found| {
                page.started = found;
                page.lay();
            },
        );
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
        self.playable()
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        let armed = self.armed.take();
        self.leaving = false;
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::PlayPause if self.playable() => cx.cmds.push(Cmd::Play(Target { media: self.media.id, episode: None })),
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
        if std::mem::take(&mut self.leaving) {
            return unresume(cx, self.media.id, |page: &mut Self, _| {
                page.started = false;
                page.lay();
            });
        }
        self.cast.chosen(index, cx);
    }

    fn picture(&self, size: (f32, f32)) -> Option<Spec> {
        draw::backdrop(&self.media, size)
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<FilmData>();
        let on_similar = self.focus.row() == 1;
        let hides = spoiler::hidden(cx.client.user().as_ref(), false).overview;
        data.set_meta(draw::meta(&mut cx.images, &self.media, hides, self.watched == Some(true)));
        self.shelf.hides = hides;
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
        data.set_cast_button(self.buttons.at(TitleButton::Cast));
        data.set_unresume_button(self.buttons.at(TitleButton::Unresume));
        data.set_directors(self.credits.directors.clone());
        data.set_liked(self.liked == Some(true));
        data.set_watched(self.watched == Some(true));
        data.set_confirm(self.armed.is_some());
        data.set_resume_seconds(self.resume.as_ref().map_or(0.0, |r| r.position_seconds) as i32);
        data.set_playable(self.playable());
    }
}

fn names<'a>(credits: impl Iterator<Item = &'a Credit>, count: usize) -> String {
    credits.take(count).map(|c| c.person.name.as_str()).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_with_no_file_has_no_play() {
        let mut page = FilmPage::new(Media::default());
        assert!(page.playable(), "not known before the title answers");
        page.set_media(Media::default());
        assert_eq!((page.buttons.at(TitleButton::Play), page.buttons.at(TitleButton::Like)), (-1, 0));
        let mut cx = Cx::test();
        page.key(Key::PlayPause, &mut cx);
        assert!(cx.cmds.is_empty());
    }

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

    #[test]
    fn the_button_that_leaves_continue_watching_goes_with_the_title() {
        let mut page = FilmPage::new(Media::default());
        page.cast.cast = vec![serde_json::from_value(serde_json::json!({"person": {"name": "n"}})).unwrap()];
        page.lay();
        assert_eq!(page.buttons.at(TitleButton::Unresume), -1);
        page.focus.set(0, 3);
        page.started = true;
        page.lay();
        assert_eq!((page.focus.col(), page.buttons.at(TitleButton::Unresume)), (4, 3), "the focus stays on the cast");
        page.focus.set(0, 3);
        page.started = false;
        page.lay();
        assert_eq!((page.focus.row(), page.focus.col()), (0, 0));
    }
}
