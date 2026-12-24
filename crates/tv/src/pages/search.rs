use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::encode;
use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::keyboard::{Event, Keyboard};
use fliks_core::models::{Media, Page as Paged};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, Page, Section, title};
use crate::draw;
use crate::shelf::{Follow, Shelf, Shown};
use crate::{AppWindow, Screen, SearchData};

pub struct SearchPage {
    keyboard: Keyboard,
    results: Vec<Media>,
    focus: Focus,
    in_results: bool,
    follow: Follow,
    shelf: Shelf,
    /// The query the results answer.
    answered: String,
    typing: Timer,
    chars: Rc<VecModel<SharedString>>,
}

impl SearchPage {
    pub fn new() -> Self {
        Self {
            keyboard: Keyboard::new("", 0, false),
            results: Vec::new(),
            focus: Focus::new(&[0], Vertical::Remember),
            in_results: false,
            follow: Follow::default(),
            shelf: Shelf::default(),
            answered: String::new(),
            typing: Timer::default(),
            chars: Rc::default(),
        }
    }

    fn search(&mut self, cx: &mut Cx) {
        let query = self.keyboard.text.clone();
        if query.trim().is_empty() {
            self.results.clear();
            self.focus.resize(&[0]);
            self.in_results = false;
            self.answered.clear();
            return;
        }
        let path = format!("/api/media?q={}&page=1&limit=20", encode(query.trim()));
        cx.fetch(
            move |c| c.get::<Paged<Media>>(&path),
            move |page: &mut Self, _, found| {
                // An answer to an older text is stale.
                if page.keyboard.text != query {
                    return;
                }
                page.results = found.data.into_iter().filter(|m| m.kind.supported()).collect();
                page.focus = Focus::new(&[page.results.len()], Vertical::Remember);
                page.in_results &= !page.results.is_empty();
                page.answered = query;
            },
        );
    }
}

impl Page for SearchPage {
    fn screen(&self) -> Screen {
        Screen::Search
    }

    fn section(&self) -> Option<Section> {
        Some(Section::Search)
    }

    fn load(&mut self, cx: &mut Cx) {
        self.search(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Up if !self.in_results && self.keyboard.row() == 0 => cx.cmds.push(Cmd::OpenBar),
            _ if !self.in_results => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
            Key::Ok => {
                if let Some(media) = self.results.get(self.focus.col()) {
                    cx.cmds.push(Cmd::Open(title(media.clone())));
                }
            }
            Key::Up => self.in_results = false,
            _ => {
                if self.focus.press(key) {
                    self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
                }
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<SearchData>();
        draw::keyboard(window, &self.chars, &self.keyboard, !self.in_results && cx.focused);
        let size = cx.size();
        let items = self.results.iter().map(|media| Shown { media, resume: None });
        let follow = (self.in_results && cx.focused).then_some(&self.follow);
        self.shelf.draw(&mut cx.images, items, self.focus.col(), follow, true, size);
        data.set_results(self.shelf.cards.clone().into());
        data.set_scroll(self.shelf.scroll);
        data.set_caption(self.shelf.caption.clone());
        data.set_none(self.results.is_empty() && !self.answered.is_empty() && self.answered == self.keyboard.text);
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        (!self.in_results).then_some(&mut self.keyboard)
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Changed => cx.after(&self.typing, TimerMode::SingleShot, Duration::from_millis(300), Self::search),
            Event::Leave if !self.results.is_empty() => {
                self.in_results = true;
                self.follow.moved(cx, |page: &mut Self, _| page.follow.settle());
            }
            _ => {}
        }
    }
}
