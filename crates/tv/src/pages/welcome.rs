//! Pairing the first remote: the search runs by itself.

use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use fliks_system::input::Event;
use slint::{ComponentHandle, Timer, TimerMode};

use super::learn::teach_unknown;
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
    /// A remote is already paired and nobody asked for more: only a button press is asked for.
    paired: bool,
    since: Option<Instant>,
}

/// How long the unattended search goes on, and the one a person asked for.
const SEARCH: Duration = Duration::from_secs(600);
const ASKED: Duration = Duration::from_secs(120);

impl WelcomePage {
    pub fn again(paired: bool) -> Self {
        let mut page = Self { again: true, paired, ..Self::default() };
        page.search.unattended = true;
        page
    }

    fn done(&self) -> Cmd {
        if self.again { Cmd::Back } else { Cmd::Next(Start::Remote) }
    }

    /// What is left of the search, and nothing on a first setup, which has no end.
    fn left(&self) -> Option<Duration> {
        let limit = if self.search.unattended { SEARCH } else { ASKED };
        self.since.filter(|_| self.again).map(|at| limit.saturating_sub(at.elapsed()))
    }

    fn poll(&mut self, cx: &mut Cx) {
        if cx.id == cx.top {
            // No note: the last look found a remote that works.
            let over = self.left().is_some_and(|left| left.is_zero());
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
        self.search.keyboards = true;
        self.since = Some(Instant::now());
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(1), Self::poll);
        self.poll(cx);
    }

    fn input(&mut self, event: &Event, cx: &mut Cx) -> bool {
        // Not on the lost remote page, where any button is meant to close it.
        !self.again && teach_unknown(event, cx)
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            // Asked with the TV's remote: the paired one may have been reset, and is paired anew.
            Key::Ok if self.paired => {
                (self.paired, self.search.unattended, self.since) = (false, false, Some(Instant::now()));
            }
            // A key that arrives proves a control works.
            Key::Ok => cx.cmds.push(self.done()),
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let data = window.global::<WelcomeData>();
        data.set_paired(self.paired);
        let asked = self.left().filter(|_| !self.search.unattended);
        data.set_seconds(asked.map_or(0, |left| left.as_secs() as i32));
        data.set_learning(false);
        data.set_key(RemoteKey::Home);
        data.set_note(self.search.note);
        data.set_code(self.search.code.as_str().into());
        data.set_device(self.search.target.as_ref().map(|d| d.name.as_str()).unwrap_or_default().into());
    }
}
