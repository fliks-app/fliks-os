//! Pairing the first remote: the search runs by itself.

use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use slint::{ComponentHandle, Timer, TimerMode};

use super::remote_search::{RemoteSearch, Searches};
use super::{Cmd, Cx, Page};
use crate::first_start::Step as Start;
use crate::{AppWindow, Note, RemoteKey, Screen, WelcomeData};

#[derive(Default)]
pub struct WelcomePage {
    search: RemoteSearch,
    timer: Timer,
    /// On a box already set up: it goes away by itself once a remote is back.
    again: bool,
    /// A remote is already paired: it may only be asleep.
    paired: bool,
    since: Option<Instant>,
}

/// How long the unattended search goes on.
const SEARCH: Duration = Duration::from_secs(600);

impl WelcomePage {
    pub fn again(paired: bool) -> Self {
        let mut page = Self { again: true, paired, ..Self::default() };
        page.search.keep = true;
        page
    }

    fn done(&self) -> Cmd {
        if self.again { Cmd::Back } else { Cmd::Next(Start::Remote) }
    }

    fn poll(&mut self, cx: &mut Cx) {
        if cx.id == cx.top {
            // No note: the last look found a remote that works.
            let over = self.since.is_some_and(|at| at.elapsed() >= SEARCH);
            if self.again && (over || self.search.note == Note::None) {
                return cx.cmds.push(Cmd::Back);
            }
            self.search.poll::<Self>(cx);
        }
    }
}

impl Searches for WelcomePage {
    fn remote(&mut self) -> &mut RemoteSearch {
        &mut self.search
    }

    fn paired(&mut self, cx: &mut Cx) {
        cx.cmds.push(self.done());
    }
}

impl Page for WelcomePage {
    fn screen(&self) -> Screen {
        Screen::Welcome
    }

    fn load(&mut self, cx: &mut Cx) {
        self.search.note = Note::Searching;
        self.since = Some(Instant::now());
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(1), Self::poll);
        self.poll(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            // A key that arrives proves a control works.
            Key::Ok => cx.cmds.push(self.done()),
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let data = window.global::<WelcomeData>();
        data.set_paired(self.paired);
        data.set_learning(false);
        data.set_key(RemoteKey::Home);
        data.set_note(self.search.note);
        data.set_code(self.search.code.as_str().into());
        data.set_device(self.search.target.as_ref().map(|d| d.name.as_str()).unwrap_or_default().into());
    }
}
