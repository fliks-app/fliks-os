//! Joining a network: its name when hidden, its password, then the attempt.

use std::rc::Rc;
use std::time::Duration;

use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use fliks_system::network::{self as net, Nearby, Security};
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, Page};
use crate::{AppWindow, EntryData, KeyboardData, Note, Screen, Title, draw, notes};

pub struct JoinPage {
    ssid: Vec<u8>,
    security: Security,
    hidden: bool,
    /// The hidden network's name is being typed.
    naming: bool,
    /// Open or saved: nothing to type before trying.
    direct: bool,
    joining: bool,
    keyboard: Keyboard,
    revealed: bool,
    /// Focus is on "Show", beside the field.
    on_reveal: bool,
    note: Note,
    attempt: u32,
    /// The last character typed has been shown long enough.
    hide: bool,
    timer: Timer,
    chars: Rc<VecModel<SharedString>>,
}

/// Dots; with `hide` false the last character is left readable.
fn masked(text: &str, hide: bool) -> String {
    let mut chars = text.chars();
    let last = chars.next_back().map(|c| if hide { '•' } else { c });
    chars.map(|_| '•').chain(last).collect()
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
            keyboard,
            revealed: true,
            on_reveal: false,
            note: Note::None,
            attempt: 0,
            hide: false,
            timer: Timer::default(),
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
        self.on_reveal = false;
        self.note = Note::Connecting;
        self.attempt += 1;
        let password = (!self.direct).then(|| self.keyboard.text.clone()).filter(|p| !p.is_empty());
        // A hidden network's security is read once it answers.
        let security = if self.hidden && password.is_none() { Security::Open } else { self.security };
        let (sys, ssid, hidden, attempt) = (cx.sys.clone(), self.ssid.clone(), self.hidden, self.attempt);
        cx.run(
            move || sys.join(&ssid, security, password.as_deref(), hidden),
            move |page: &mut Self, cx, result: Result<(), net::Error>| {
                if attempt != page.attempt {
                    return;
                }
                page.joining = false;
                match result {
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
                self.on_reveal = false;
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
            Key::Ok if self.on_reveal => self.revealed = !self.revealed,
            Key::Down if self.on_reveal => self.on_reveal = false,
            _ if self.on_reveal => {}
            Key::Up if self.keyboard.row() == 0 && !self.naming => self.on_reveal = true,
            _ => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
        }
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        (!self.joining && !self.direct && !self.on_reveal).then_some(&mut self.keyboard)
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
                (self.note, self.hide) = (Note::None, false);
                cx.after(&self.timer, TimerMode::SingleShot, Duration::from_secs(1), |page: &mut Self, _| page.hide = true);
            }
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let typing = !self.direct && !self.joining;
        draw::keyboard(window, &self.chars, &self.keyboard, cx.focused && !self.on_reveal);
        let secret = !self.naming;
        if secret && !self.revealed {
            window.global::<KeyboardData>().set_text(masked(&self.keyboard.text, self.hide).into());
        }
        let data = window.global::<EntryData>();
        data.set_title(if self.naming { Title::NetworkName } else { Title::PasswordOf });
        data.set_name(String::from_utf8_lossy(&self.ssid).into_owned().into());
        if self.direct && self.security == Security::Open {
            data.set_title(Title::None);
        }
        data.set_typing(typing);
        data.set_secret(secret);
        data.set_revealed(self.revealed);
        data.set_reveal_focused(self.on_reveal);
        data.set_submit(if self.joining {
            3
        } else if self.naming {
            0
        } else {
            1
        });
        data.set_note(self.note);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_last_character_shows() {
        assert_eq!(super::masked("abc", false), "••c");
        assert_eq!(super::masked("abc", true), "•••");
        assert_eq!(super::masked("", false), "");
    }
}
