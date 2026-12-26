use std::rc::Rc;

use fliks_core::api::{self, Client, Result};
use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use slint::{ComponentHandle, SharedString, VecModel};

use super::{Cmd, Cx, Field, Page};
use crate::{AddressData, AppWindow, Screen, draw};

pub struct AddressPage {
    keyboard: Keyboard,
    /// 1: not found, 2: searching.
    state: i32,
    attempt: u32,
    chars: Rc<VecModel<SharedString>>,
    /// Focus is on "Set up with a phone", under the keyboard.
    on_phone: bool,
    /// Offered only while signed out: the setup signs in by itself.
    phone: bool,
}

impl AddressPage {
    /// `server`: the address in use, shown as it can be typed again, or nothing.
    pub fn new(server: &str) -> Self {
        Self {
            keyboard: Keyboard::new(api::as_typed(server), 2, true),
            state: 0,
            attempt: 0,
            chars: Rc::default(),
            on_phone: false,
            phone: false,
        }
    }

    fn connect(&mut self, cx: &mut Cx) {
        if self.state == 2 {
            return;
        }
        self.state = 2;
        self.attempt += 1;
        let attempt = self.attempt;
        let typed = self.keyboard.text.clone();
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
        let sys = cx.sys.clone();
        cx.run(move || sys.phone_offered(), |page: &mut Self, cx, offered| page.phone = offered && !cx.client.signed_in());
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
            Key::Up if self.on_phone => self.on_phone = false,
            Key::Ok if self.on_phone => cx.cmds.push(Cmd::PhoneSetup),
            _ if self.on_phone => {}
            _ => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        draw::keyboard(window, &self.chars, &self.keyboard, cx.focused && !self.on_phone);
        let data = window.global::<AddressData>();
        data.set_state(self.state);
        data.set_phone(self.phone);
        data.set_on_phone(self.on_phone);
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        (!self.on_phone).then_some(&mut self.keyboard)
    }

    fn field(&mut self) -> Option<Field<'_>> {
        (self.state != 2).then_some(Field { kind: "address", secret: false, keyboard: &mut self.keyboard })
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Changed if self.state == 1 => self.state = 0,
            Event::Submit => self.connect(cx),
            Event::Leave => self.on_phone = self.phone,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_left_as_shown_keeps_its_meaning() {
        assert_eq!(AddressPage::new("http://fliks.example.org").keyboard.text, "http://fliks.example.org");
        assert_eq!(AddressPage::new("http://192.168.1.10:3000").keyboard.text, "192.168.1.10:3000");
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
