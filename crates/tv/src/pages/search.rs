use std::rc::Rc;
use std::time::Duration;

use fliks_core::focus::{Focus, Key, Vertical};
use fliks_core::keyboard::{Event, Keyboard};
use fliks_core::models::{Media, Page as Paged};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, Page, Section, title};
use crate::draw::{self, near, scroll, sync};
use crate::images::Spec;
use crate::{AppWindow, Card, Screen, SearchData};

pub struct SearchPage {
    keyboard: Keyboard,
    results: Vec<Media>,
    focus: Focus,
    in_results: bool,
    first: usize,
    /// The query the results answer.
    answered: String,
    typing: Timer,
    chars: Rc<VecModel<SharedString>>,
    cards: Rc<VecModel<Card>>,
}

impl SearchPage {
    pub fn new() -> Self {
        Self {
            keyboard: Keyboard::new("", 0, false),
            results: Vec::new(),
            focus: Focus::new(&[0], Vertical::Remember),
            in_results: false,
            first: 0,
            answered: String::new(),
            typing: Timer::default(),
            chars: Rc::default(),
            cards: Rc::default(),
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
                page.first = 0;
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
                if !self.focus.press(key) && key == Key::Left {
                    return cx.cmds.push(Cmd::OpenRail);
                }
                self.first = scroll(self.first, self.focus.col(), cx.across(284.0, 220.0, 30.0));
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) -> Option<Spec> {
        let data = window.global::<SearchData>();
        draw::keyboard(window, &self.chars, &self.keyboard, !self.in_results && cx.focused);
        let visible = cx.across(284.0, 220.0, 30.0);
        let cards = self.results.iter().enumerate().map(|(c, m)| {
            let focused = self.in_results && cx.focused && c == self.focus.col();
            draw::poster(&mut cx.images, m, c, near(c, self.first, visible), 220, focused)
        });
        sync(&self.cards, cards.collect());
        data.set_results(self.cards.clone().into());
        data.set_first(self.first as i32);
        data.set_none(self.results.is_empty() && !self.answered.is_empty() && self.answered == self.keyboard.text);
        None
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        (!self.in_results).then_some(&mut self.keyboard)
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Changed => cx.after(&self.typing, TimerMode::SingleShot, Duration::from_millis(300), Self::search),
            Event::Leave => self.in_results = !self.results.is_empty(),
            _ => {}
        }
    }
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}
