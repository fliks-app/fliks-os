//! The first start's own pages: the language and the network.

use std::time::Duration;

use fliks_core::focus::Key;
use slint::{Timer, TimerMode};

use super::list::{Head, ListView};
use super::network::{self, Item, Joined, NetworkPane, Snapshot};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::first_start::Step;
use crate::prefs::LANGUAGES;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Btn, Note, Row, RowIcon, Screen, Title};

#[derive(Default)]
pub struct LanguagePage {
    cursor: Cursor<&'static str>,
    /// The person pressed a key: the TV's language no longer moves the focus.
    moved: bool,
    view: ListView,
}

impl Page for LanguagePage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, _cx: &mut Cx) {
        self.cursor.set(LANGUAGES.map(|(code, _)| code).into(), Vec::new());
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        self.moved = true;
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => {
                cx.prefs.settings.language = self.cursor.current().map(|l| l.to_string());
                cx.prefs.apply_language();
                cx.save_prefs();
                cx.cmds.push(Cmd::Next(Step::Language));
            }
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        if !self.moved {
            self.cursor.focus(if cx.prefs.french() { &"fr" } else { &"en" });
        }
        let rows = LANGUAGES.map(|(_, name)| Row { icon: RowIcon::Language, text: name.into(), ..row() });
        let mut sheet = Sheet::new(ListView::SETUP);
        let focus = LANGUAGES.iter().position(|(code, _)| self.cursor.current() == Some(code));
        sheet.list(rows.into(), focus, 2, &mut 0.0);
        self.view.draw(window, Head { title: Title::ChooseLanguage, setup: true, ..Head::default() }, sheet);
    }
}

pub struct NetworkStep {
    /// Part of the first start, else opened from a failure.
    first: bool,
    pane: NetworkPane,
    was_online: Option<bool>,
    /// The network last looked at for a sign-in page.
    checked: Option<Joined>,
    timer: Timer,
    busy: bool,
    ticks: u32,
    view: ListView,
}

impl NetworkStep {
    pub fn new(first: bool) -> Self {
        Self {
            first,
            pane: NetworkPane::default(),
            was_online: None,
            checked: None,
            timer: Timer::default(),
            busy: false,
            ticks: 0,
            view: ListView::default(),
        }
    }

    /// Opened by the app for want of a network: it closes even if one came up meanwhile.
    pub fn lost() -> Self {
        Self { was_online: Some(false), ..Self::new(false) }
    }

    fn buttons(&self) -> &'static [(Item, Btn)] {
        Self::buttons_for(self.pane.online())
    }

    fn buttons_for(online: Option<bool>) -> &'static [(Item, Btn)] {
        match online {
            Some(true) => &[(Item::Other, Btn::OtherNetwork), (Item::Continue, Btn::Continue)],
            _ => &[(Item::Other, Btn::OtherNetwork)],
        }
    }

    fn advance(&mut self, cx: &mut Cx) {
        cx.cmds.push(if self.first { Cmd::Next(Step::Network) } else { Cmd::Back });
    }

    /// The cursor walks the buttons that are drawn.
    fn show(&mut self, snapshot: Snapshot) {
        let items: Vec<Item> = Self::buttons_for(Some(snapshot.online())).iter().map(|b| b.0.clone()).collect();
        self.pane.update(snapshot, &items);
    }

    fn refresh(&mut self, cx: &mut Cx) {
        if self.busy || cx.id != cx.top {
            return;
        }
        self.busy = true;
        self.ticks += 1;
        let (sys, scan) = (cx.sys.clone(), self.ticks % 5 == 1);
        // The third party is only asked while no server is known.
        let (check, last) = (cx.client.server().is_none(), self.checked.clone());
        cx.run(
            move || {
                if scan {
                    sys.scan();
                }
                let snapshot = network::snapshot(sys.as_ref());
                let network = snapshot.network();
                let found = (check && network.is_some() && network != last).then(|| sys.sign_in_page());
                (snapshot, network, found)
            },
            |page: &mut Self, cx, (snapshot, network, found)| {
                page.busy = false;
                if network != page.checked {
                    page.pane.sign_in_page = false;
                }
                page.pane.sign_in_page = found.unwrap_or(page.pane.sign_in_page);
                page.checked = network;
                page.show(snapshot);
                let online = page.pane.online();
                // Only a change moves on: coming back here must not bounce forward.
                let joined = page.was_online == Some(false) && online == Some(true);
                page.was_online = online;
                // Stays for the note to be read; "Continue" still goes on.
                if joined && !page.pane.sign_in_page && cx.id == cx.top {
                    page.advance(cx);
                }
            },
        );
    }
}

impl Page for NetworkStep {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(2), Self::refresh);
        self.refresh(cx);
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.busy = false;
        self.refresh(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok if self.pane.cursor.current() == Some(&Item::Continue) && self.pane.online() == Some(true) => self.advance(cx),
            _ => {
                self.pane.key(key, cx);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let mut sheet = Sheet::new(ListView::SETUP);
        let (wifi, waiting) = (self.pane.wifi(), self.pane.waiting());
        // Without a Wi-Fi card, the cable is all there is to show.
        let mut note = self.pane.draw(&mut sheet, !wifi, cx.focused, 5);
        if wifi && note == Note::None && self.pane.online() == Some(false) {
            note = Note::Cable;
        }
        self.pane.buttons(&mut sheet, self.buttons(), cx.focused);
        let title = match self.pane.online() {
            _ if wifi => Title::ChooseNetwork,
            Some(false) => Title::PlugCable,
            _ => Title::Network,
        };
        self.view.draw(window, Head { title, note, setup: true, waiting, ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use fliks_system::network as net;

    use super::*;

    #[test]
    fn a_sign_in_page_does_not_stop_the_setup() {
        let mut page = NetworkStep::new(true);
        page.pane.sign_in_page = true;
        let state = net::State { ethernet: None, wifi: None, active: Some(net::Link::Ethernet) };
        page.show(Snapshot { state: Ok(state), nearby: Vec::new() });
        assert!(page.buttons().iter().any(|b| b.0 == Item::Continue));
    }

    #[test]
    fn the_cursor_never_reaches_a_button_that_is_not_drawn() {
        let mut page = NetworkStep::new(true);
        page.show(Snapshot { state: Err(net::Error::Unavailable), nearby: Vec::new() });
        page.pane.cursor.press(Key::Right);
        page.pane.cursor.press(Key::Down);
        assert!(page.pane.cursor.current() == Some(&Item::Other));
    }
}
