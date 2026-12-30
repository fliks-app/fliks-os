//! Joining a network: its name when hidden, its password, then the attempt.

use std::rc::Rc;
use std::time::Duration;

use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use fliks_system::network::{self as net, Nearby, Security};
use slint::{SharedString, TimerMode, VecModel};

use super::entry::{self, EntryHead};
use super::secret::Secret;
use super::{Cmd, Cx, Field, Page};
use crate::{AppWindow, Note, Screen, Title, draw, notes};

pub struct JoinPage {
    ssid: Vec<u8>,
    security: Security,
    hidden: bool,
    /// The hidden network's name is being typed.
    naming: bool,
    /// Open or saved: nothing to type before trying.
    direct: bool,
    joining: bool,
    /// Kept for later rather than joined, and whether that is done.
    later: bool,
    saved: bool,
    keyboard: Keyboard,
    secret: Secret,
    note: Note,
    attempt: u32,
    chars: Rc<VecModel<SharedString>>,
}

impl JoinPage {
    fn build(ssid: Vec<u8>, security: Security, hidden: bool, direct: bool) -> Self {
        let keyboard = Keyboard::new("", 0, true);
        let chars = Rc::default();
        let naming = hidden;
        Self {
            ssid,
            security,
            hidden,
            naming,
            direct,
            joining: false,
            later: false,
            saved: false,
            keyboard,
            secret: Secret::new(true),
            note: Note::None,
            attempt: 0,
            chars,
        }
    }

    pub fn new(network: &Nearby) -> Self {
        let direct = network.known || network.security == Security::Open;
        Self::build(network.ssid.clone(), network.security, false, direct)
    }

    pub fn hidden() -> Self {
        Self::build(Vec::new(), Security::Wpa2, true, false)
    }

    /// A network typed by name and saved untried: of another home, or out of reach.
    pub fn add() -> Self {
        Self { later: true, ..Self::hidden() }
    }

    /// Which text is being typed, for the draft.
    fn which(&self) -> String {
        if self.naming { "network name".into() } else { format!("password of {:?}", self.ssid) }
    }

    fn keep(&self, cx: &mut Cx) {
        cx.draft = Some((self.which(), self.keyboard.text.clone()));
    }

    fn restore(&mut self, cx: &mut Cx) {
        if let Some((_, text)) = cx.draft.as_ref().filter(|(which, _)| *which == self.which()) {
            self.keyboard = Keyboard::new(text, 0, true);
        }
    }

    fn join(&mut self, cx: &mut Cx) {
        self.joining = true;
        self.secret.on_reveal = false;
        self.note = if self.later { Note::PleaseWait } else { Note::Connecting };
        self.attempt += 1;
        let password = (!self.direct).then(|| self.keyboard.text.clone()).filter(|p| !p.is_empty());
        // A hidden network's security is read once it answers.
        let security = if self.hidden && password.is_none() { Security::Open } else { self.security };
        let (sys, ssid, hidden, attempt, later) = (cx.sys.clone(), self.ssid.clone(), self.hidden, self.attempt, self.later);
        cx.run(
            move || {
                if later { sys.save_network(&ssid, password.as_deref()) } else { sys.join(&ssid, security, password.as_deref(), hidden) }
            },
            move |page: &mut Self, cx, result: Result<(), net::Error>| {
                if attempt != page.attempt {
                    return;
                }
                page.joining = false;
                match result {
                    Ok(()) if page.later => {
                        cx.draft = None;
                        (page.saved, page.note) = (true, Note::Saved);
                    }
                    Ok(()) => {
                        cx.draft = None;
                        cx.cmds.push(Cmd::Back);
                    }
                    Err(e) => {
                        page.note = notes::network(&e);
                        // A saved password that no longer works is asked again.
                        page.direct &= page.security == Security::Open || e != net::Error::WrongPassword;
                    }
                }
            },
        );
    }
}

impl Page for JoinPage {
    fn screen(&self) -> Screen {
        Screen::Entry
    }

    fn load(&mut self, cx: &mut Cx) {
        if self.direct {
            self.join(cx);
        } else {
            self.restore(cx);
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Ok | Key::Back if self.saved => cx.cmds.push(Cmd::Back),
            _ if self.saved => {}
            _ if self.joining => {
                if matches!(key, Key::Back | Key::Ok) {
                    let sys = cx.sys.clone();
                    std::thread::spawn(move || sys.cancel_join());
                    self.attempt += 1;
                    self.joining = false;
                    self.note = Note::Cancelled;
                    if self.direct {
                        cx.cmds.push(Cmd::Back);
                    }
                }
            }
            Key::Back if self.hidden && !self.naming => {
                self.keep(cx);
                self.naming = true;
                self.secret.on_reveal = false;
                self.keyboard = Keyboard::new(&String::from_utf8_lossy(&self.ssid), 0, true);
            }
            Key::Back => {
                if !self.direct {
                    self.keep(cx);
                }
                cx.cmds.push(Cmd::Back);
            }
            // Open or saved and it failed: the button tries again.
            Key::Ok if self.direct => self.join(cx),
            _ if self.direct => {}
            _ if self.secret.key(key, self.keyboard.row() == 0 && !self.naming) => {}
            _ => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
        }
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        (!self.joining && !self.saved && !self.direct && !self.secret.on_reveal).then_some(&mut self.keyboard)
    }

    fn field(&mut self) -> Option<Field<'_>> {
        let (kind, secret) = if self.naming { ("name", false) } else { ("password", true) };
        (!self.joining && !self.saved && !self.direct).then_some(Field { kind, secret, keyboard: &mut self.keyboard })
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Submit if self.naming && !self.keyboard.text.is_empty() => {
                self.ssid = self.keyboard.text.clone().into_bytes();
                self.naming = false;
                self.keyboard = Keyboard::new("", 0, true);
                self.restore(cx);
            }
            Event::Submit if !self.naming => self.join(cx),
            Event::Changed => {
                (self.note, self.secret.hide) = (Note::None, false);
                cx.after(&self.secret.timer, TimerMode::SingleShot, Duration::from_secs(1), |page: &mut Self, _| page.secret.hide = true);
            }
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let typing = !self.direct && !self.joining && !self.saved;
        draw::keyboard(window, &self.chars, &self.keyboard, cx.focused && !self.secret.on_reveal);
        let secret = self.secret.draw(window, &self.keyboard.text, !self.naming);
        let title = if self.saved || (self.direct && self.security == Security::Open) {
            Title::None
        } else if self.naming {
            Title::NetworkName
        } else {
            Title::PasswordOf
        };
        let submit = if self.joining {
            3
        } else if self.naming || self.saved {
            0
        } else if self.later {
            2
        } else {
            1
        };
        let name = String::from_utf8_lossy(&self.ssid);
        entry::draw_head(window, EntryHead { title, name: &name, note: self.note, typing, secret, submit, ..EntryHead::default() });
    }
}
