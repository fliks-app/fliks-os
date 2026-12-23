//! Pairing the first remote: the search runs by itself.

use std::time::Duration;

use fliks_core::focus::Key;
use slint::{ComponentHandle, Timer, TimerMode};

use super::remote_search::{RemoteSearch, Searches};
use super::{Cmd, Cx, Page};
use crate::first_start::Step as Start;
use crate::images::Spec;
use crate::{AppWindow, Note, RemoteKey, Screen, WelcomeData};

#[derive(Default)]
pub struct WelcomePage {
    search: RemoteSearch,
    timer: Timer,
}

impl WelcomePage {
    fn poll(&mut self, cx: &mut Cx) {
        if cx.id == cx.top {
            self.search.poll::<Self>(cx);
        }
    }
}

impl Searches for WelcomePage {
    fn remote(&mut self) -> &mut RemoteSearch {
        &mut self.search
    }

    fn paired(&mut self, cx: &mut Cx) {
        cx.cmds.push(Cmd::Next(Start::Remote));
    }
}

impl Page for WelcomePage {
    fn screen(&self) -> Screen {
        Screen::Welcome
    }

    fn load(&mut self, cx: &mut Cx) {
        self.search.note = Note::Searching;
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(1), Self::poll);
        self.poll(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            // A key that arrives proves a control works.
            Key::Ok => cx.cmds.push(Cmd::Next(Start::Remote)),
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) -> Option<Spec> {
        let data = window.global::<WelcomeData>();
        data.set_learning(false);
        data.set_key(RemoteKey::Home);
        data.set_note(self.search.note);
        data.set_code(self.search.code.as_str().into());
        data.set_device(self.search.target.as_ref().map(|d| d.name.as_str()).unwrap_or_default().into());
        None
    }
}
