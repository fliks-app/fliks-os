use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::{Client, Result};
use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use fliks_core::lan::{self, Found};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, Page};
use crate::{AddressData, AppWindow, Screen, draw};

pub struct AddressPage {
    keyboard: Keyboard,
    /// 1: not found, 2: searching.
    state: i32,
    attempt: u32,
    chars: Rc<VecModel<SharedString>>,
    /// The servers announced on this network.
    servers: Vec<Found>,
    /// The one that has focus, above the keyboard.
    on_server: Option<usize>,
    rows: Rc<VecModel<SharedString>>,
    again: Timer,
    searching: bool,
}

/// What fits in one row.
const SHOWN: usize = 3;
const SEARCH: Duration = Duration::from_secs(2);

impl AddressPage {
    pub fn new(typed: &str) -> Self {
        Self {
            keyboard: Keyboard::new(typed, 2, true),
            state: 0,
            attempt: 0,
            chars: Rc::default(),
            servers: Vec::new(),
            on_server: None,
            rows: Rc::default(),
            again: Timer::default(),
            searching: false,
        }
    }

    fn tick(&mut self, cx: &mut Cx) {
        if cx.id == cx.top {
            self.search(cx);
        }
    }

    fn search(&mut self, cx: &mut Cx) {
        if std::mem::replace(&mut self.searching, true) {
            return;
        }
        cx.run(
            || lan::discover(SEARCH),
            |page: &mut Self, _, servers| {
                page.searching = false;
                page.list(servers);
            },
        );
    }

    /// The one with focus keeps it; a server missing from one answer stays listed.
    fn list(&mut self, servers: Vec<Found>) {
        for server in servers {
            match self.servers.iter().position(|s| s.address == server.address) {
                Some(at) => self.servers[at].name = server.name,
                None if self.servers.len() < SHOWN => self.servers.push(server),
                None => {}
            }
        }
    }

    fn connect(&mut self, cx: &mut Cx) {
        if self.state == 2 {
            return;
        }
        self.state = 2;
        self.attempt += 1;
        let attempt = self.attempt;
        let typed = self.on_server.and_then(|i| self.servers.get(i)).map_or_else(|| self.keyboard.text.clone(), |s| s.address.clone());
        cx.spawn(
            move |c| c.find(&typed),
            move |page: &mut Self, cx, answer| {
                let client = cx.client.clone();
                cx.cmds.extend(page.found(&client, attempt, answer));
            },
        );
    }

    /// Keeps the server found, unless the search was given up.
    fn found(&mut self, client: &Client, attempt: u32, answer: Result<String>) -> Option<Cmd> {
        if attempt != self.attempt {
            return None;
        }
        self.state = 0;
        match answer.and_then(|server| client.use_server(server)) {
            Ok(()) if client.signed_in() => Some(Cmd::Home),
            Ok(()) => Some(Cmd::Pair),
            Err(_) => {
                self.state = 1;
                None
            }
        }
    }
}

impl Page for AddressPage {
    fn screen(&self) -> Screen {
        Screen::Address
    }

    fn load(&mut self, cx: &mut Cx) {
        cx.after(&self.again, TimerMode::Repeated, SEARCH * 3, Self::tick);
        self.search(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            // Back while searching gives the keyboard back.
            Key::Back if self.state == 2 => {
                self.attempt += 1;
                self.state = 0;
            }
            Key::Back => cx.cmds.push(Cmd::Back),
            _ if self.state == 2 => {}
            Key::Up if self.keyboard.row() == 0 && !self.servers.is_empty() => self.on_server = Some(self.on_server.unwrap_or(0)),
            Key::Left if self.on_server.is_some() => self.on_server = self.on_server.map(|i| i.saturating_sub(1)),
            Key::Right if self.on_server.is_some() => self.on_server = self.on_server.map(|i| (i + 1).min(self.servers.len() - 1)),
            Key::Down if self.on_server.is_some() => self.on_server = None,
            Key::Ok if self.on_server.is_some() => self.connect(cx),
            _ if self.on_server.is_some() => {}
            _ => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        draw::keyboard(window, &self.chars, &self.keyboard, cx.focused && self.on_server.is_none());
        let data = window.global::<AddressData>();
        data.set_state(self.state);
        let row = |s: &Found| format!("{} · {}", s.name, s.address.trim_start_matches("http://")).into();
        draw::sync(&self.rows, self.servers.iter().map(row).collect());
        data.set_found(self.rows.clone().into());
        data.set_at(self.on_server.filter(|_| cx.focused).map_or(-1, |i| i as i32));
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        self.on_server.is_none().then_some(&mut self.keyboard)
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Changed if self.state == 1 => self.state = 0,
            Event::Submit => self.connect(cx),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_server_keeps_its_place() {
        let server = |name: &str, port| Found { name: name.into(), address: format!("http://192.0.2.1:{port}") };
        let mut page = AddressPage::new("");
        page.list(vec![server("b", 1)]);
        page.list(vec![server("a", 2), server("c", 3), server("d", 4)]);
        page.list(Vec::new());
        assert_eq!(page.servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["b", "a", "c"]);
    }

    #[test]
    fn a_cancelled_search_stores_nothing() {
        let dir = std::env::temp_dir().join(format!("fliks-address-{}", std::process::id()));
        let client = Client::open(dir.join("session.json")).unwrap();
        let mut page = AddressPage::new("");
        page.attempt = 2;
        assert!(page.found(&client, 1, Ok("http://old".into())).is_none());
        assert_eq!(client.server(), None);
        assert!(matches!(page.found(&client, 2, Ok("http://new".into())), Some(Cmd::Pair)));
        assert_eq!(client.server().as_deref(), Some("http://new"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
