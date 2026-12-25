//! An administrator's password, before what destroys the home's library.

use std::rc::Rc;
use std::time::Duration;

use fliks_core::api::Error;
use fliks_core::focus::Key;
use fliks_core::keyboard::{Event, Keyboard};
use fliks_system::hosting;
use slint::{ComponentHandle, SharedString, TimerMode, VecModel};

use super::secret::Secret;
use super::{Cmd, Cx, Page};
use crate::{AppWindow, EntryData, Note, Screen, Title, draw};

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Looking,
    /// Installed but off: nothing can check a password.
    Off,
    Name,
    Password,
    Checking,
}

enum Found {
    /// No server, no account yet, or one that does not answer: nothing to prove.
    Open,
    Off,
    /// With an administrator the box already knows.
    Ask(String),
}

pub struct ProofPage {
    /// What the password allows, done once the page is gone.
    then: Option<Cmd>,
    step: Step,
    name: String,
    keyboard: Keyboard,
    secret: Secret,
    note: Note,
    chars: Rc<VecModel<SharedString>>,
}

/// The note for a password the server refused; `None` when it did not answer at all.
fn refusal(answer: &Result<bool, Error>) -> Option<Note> {
    match answer {
        Ok(true) => Some(Note::None),
        Ok(false) => Some(Note::NotAdmin),
        Err(Error::Status(400 | 401 | 403)) => Some(Note::ShareDenied),
        Err(Error::Status(429)) => Some(Note::TooMany),
        Err(_) => None,
    }
}

impl ProofPage {
    pub fn new(then: Cmd) -> Self {
        Self {
            then: Some(then),
            step: Step::Looking,
            name: String::new(),
            keyboard: Keyboard::new("", 0, true),
            secret: Secret::new(false),
            note: Note::None,
            chars: Rc::default(),
        }
    }

    fn ask_name(&mut self) {
        self.step = Step::Name;
        self.secret.on_reveal = false;
        self.keyboard = Keyboard::new(&self.name, 0, true);
    }

    fn ask_password(&mut self) {
        self.step = Step::Password;
        self.keyboard = Keyboard::new("", 0, true);
    }

    fn pass(&mut self, cx: &mut Cx) {
        cx.cmds.push(Cmd::Back);
        cx.cmds.extend(self.then.take());
    }

    fn check(&mut self, cx: &mut Cx) {
        self.step = Step::Checking;
        self.note = Note::Connecting;
        self.secret.on_reveal = false;
        // Taken out of the field: kept nowhere once sent.
        let password = std::mem::replace(&mut self.keyboard, Keyboard::new("", 0, true)).text;
        let (client, name) = (cx.client.clone(), self.name.clone());
        cx.run(
            move || client.proves_admin(hosting::URL, &name, &password),
            |page: &mut Self, cx, answer: Result<bool, Error>| match refusal(&answer) {
                Some(Note::None) | None => page.pass(cx),
                Some(note) => {
                    page.ask_password();
                    page.note = note;
                }
            },
        );
    }
}

impl Page for ProofPage {
    fn screen(&self) -> Screen {
        Screen::Entry
    }

    fn load(&mut self, cx: &mut Cx) {
        let (sys, client) = (cx.sys.clone(), cx.client.clone());
        cx.run(
            move || match sys.own_server() {
                Some(own) if own.installed && !own.on => Found::Off,
                Some(own) if own.installed && client.awaits_admin(hosting::URL).is_ok_and(|awaits| !awaits) => {
                    let known = client.accounts().into_iter().filter(|a| a.server == hosting::URL).filter_map(|a| a.user);
                    Found::Ask(known.into_iter().find(|u| u.admin).map(|u| u.name).unwrap_or_default())
                }
                _ => Found::Open,
            },
            |page: &mut Self, cx, found| match found {
                Found::Open => page.pass(cx),
                Found::Off => (page.step, page.note) = (Step::Off, Note::ServerOff),
                Found::Ask(name) if name.is_empty() => page.ask_name(),
                Found::Ask(name) => {
                    page.name = name;
                    page.ask_password();
                }
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match (self.step, key) {
            (Step::Password, Key::Back) => self.ask_name(),
            (_, Key::Back) => cx.cmds.push(Cmd::Back),
            // The only button left is "Cancel".
            (Step::Looking | Step::Off | Step::Checking, Key::Ok) => cx.cmds.push(Cmd::Back),
            (Step::Looking | Step::Off | Step::Checking, _) => {}
            (Step::Password, _) if self.secret.key(key, self.keyboard.row() == 0) => {}
            _ => {
                let event = self.keyboard.press(key);
                self.text_event(event, cx);
            }
        }
    }

    fn keyboard(&mut self) -> Option<&mut Keyboard> {
        (matches!(self.step, Step::Name | Step::Password) && !self.secret.on_reveal).then_some(&mut self.keyboard)
    }

    fn text_event(&mut self, event: Event, cx: &mut Cx) {
        match event {
            Event::Submit if self.step == Step::Name && !self.keyboard.text.trim().is_empty() => {
                self.name = self.keyboard.text.trim().into();
                self.ask_password();
            }
            Event::Submit if self.step == Step::Password && !self.keyboard.text.is_empty() => self.check(cx),
            Event::Changed => {
                (self.note, self.secret.hide) = (Note::None, false);
                cx.after(&self.secret.timer, TimerMode::SingleShot, Duration::from_secs(1), |page: &mut Self, _| {
                    page.secret.hide = true;
                });
            }
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let typing = matches!(self.step, Step::Name | Step::Password);
        draw::keyboard(window, &self.chars, &self.keyboard, cx.focused && !self.secret.on_reveal);
        self.secret.draw(window, &self.keyboard.text, self.step == Step::Password);
        let data = window.global::<EntryData>();
        data.set_title(match self.step {
            Step::Name => Title::AdminName,
            Step::Password => Title::PasswordOf,
            _ => Title::Server,
        });
        data.set_name(self.name.as_str().into());
        data.set_typing(typing);
        data.set_submit(if typing { 0 } else { 3 });
        data.set_note(self.note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_server_that_does_not_answer_lets_a_bad_password_through() {
        assert_eq!(refusal(&Ok(true)), Some(Note::None));
        assert_eq!(refusal(&Ok(false)), Some(Note::NotAdmin));
        assert_eq!(refusal(&Err(Error::Status(401))), Some(Note::ShareDenied));
        assert_eq!(refusal(&Err(Error::Status(429))), Some(Note::TooMany));
        assert_eq!(refusal(&Err(Error::Status(502))), None);
        assert_eq!(refusal(&Err(Error::Offline("refused".into()))), None);
    }
}
