use std::rc::Rc;
use std::time::{Duration, Instant};

use fliks_core::api::{Client, Pairing, PairingStatus, Result};
use fliks_core::focus::Key;
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, Page};
use crate::app;
use crate::draw::sync;
use crate::{AppWindow, CodeData, Screen};

/// Quick sign-in: a code to approve on another device.
#[derive(Default)]
pub struct CodePage {
    /// The code, its end, and the server it comes from: no other one hears of it.
    pairing: Option<(Pairing, Instant, String)>,
    busy: bool,
    poll: Timer,
    digits: Rc<VecModel<SharedString>>,
    /// The focused button, when there are two.
    at: usize,
    /// Whether a phone can set the box up.
    phone: bool,
}

impl CodePage {
    fn ask(&mut self, cx: &mut Cx) {
        self.busy = true;
        self.pairing = None;
        let (name, server) = (cx.prefs.name().to_string(), cx.client.server().unwrap_or_default());
        cx.fetch(
            move |c| Ok((c.pairing_request_on(&server, &name)?, server)),
            |page: &mut Self, _, (pairing, server): (Pairing, String)| {
                let end = Instant::now() + Duration::from_secs(pairing.expires_in);
                page.pairing = Some((pairing, end, server));
                page.busy = false;
            },
        );
    }

    /// Asks about the pending code on its own server, even when another one is in use by now.
    fn status(&self) -> Option<impl FnOnce(&Client) -> Result<PairingStatus> + Send + use<>> {
        let (pairing, _, server) = self.pairing.as_ref()?;
        let (pairing, server) = (pairing.pairing_id.clone(), server.clone());
        Some(move |c: &Client| c.pairing_status_on(&server, &pairing))
    }

    /// Under the phone setup the server may change: nothing is asked meanwhile.
    fn tick(&mut self, cx: &mut Cx) {
        if cx.id == cx.top {
            self.poll(cx);
        }
    }

    fn poll(&mut self, cx: &mut Cx) {
        let (false, Some((_, end, _))) = (self.busy, &self.pairing) else { return };
        if Instant::now() >= *end {
            return self.ask(cx);
        }
        let Some(status) = self.status() else { return };
        self.busy = true;
        cx.spawn(status, Self::polled);
    }

    fn polled(&mut self, cx: &mut Cx, status: Result<PairingStatus>) {
        match status {
            // Still busy: nothing is left to ask.
            Ok(PairingStatus::Approved(approval)) => cx.cmds.push(Cmd::Approved(approval)),
            Ok(PairingStatus::Pending) => self.busy = false,
            // The next poll asks again, about the same code.
            Err(e) if e.passes() => self.busy = false,
            Ok(PairingStatus::Over) | Err(_) => self.ask(cx),
        }
    }
}

impl Page for CodePage {
    fn screen(&self) -> Screen {
        Screen::Code
    }

    fn ready(&self) -> bool {
        self.pairing.is_some()
    }

    fn load(&mut self, cx: &mut Cx) {
        self.ask(cx);
        let sys = cx.sys.clone();
        cx.run(move || sys.phone_offered(), |page: &mut Self, _, offered| page.phone = offered);
        let id = cx.id;
        // Nobody reads a code in the dark: nothing is asked in standby.
        self.poll.start(TimerMode::Repeated, Duration::from_secs(2), move || {
            app::with(|a| {
                if !a.asleep() {
                    a.on_page(id, Self::tick);
                }
            });
        });
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.ask(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Left => self.at = 0,
            Key::Right if self.phone => self.at = 1,
            // The phone first: a stray OK must not forget the server.
            Key::Ok if self.phone && self.at == 0 => cx.cmds.push(Cmd::PhoneSetup),
            Key::Ok => cx.cmds.push(Cmd::ChangeServer),
            Key::Back => cx.cmds.push(Cmd::Back),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        let data = window.global::<CodeData>();
        let code = self.code().unwrap_or_default();
        sync(&self.digits, code.chars().map(|d| d.to_string().into()).collect());
        data.set_digits(self.digits.clone().into());
        data.set_phone(self.phone);
        data.set_at(self.at as i32);
        data.set_name(cx.prefs.name().into());
    }

    fn code(&self) -> Option<&str> {
        self.pairing.as_ref().map(|(p, ..)| p.code.as_str())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};

    use super::*;

    #[test]
    fn a_missed_answer_keeps_the_code() {
        let pairing = Pairing { pairing_id: "p".into(), code: "1234".into(), expires_in: 60 };
        let pairing = Some((pairing, Instant::now() + Duration::from_secs(60), String::new()));
        let mut page = CodePage { pairing, busy: true, ..CodePage::default() };
        page.polled(&mut Cx::test(), Err(fliks_core::api::Error::Offline("blip".into())));
        assert_eq!((page.code(), page.busy), (Some("1234"), false));
    }

    #[test]
    fn a_code_page_never_asks_another_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let asked = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            BufReader::new(&stream).lines().map_while(|l| l.ok().filter(|l| !l.is_empty())).for_each(drop);
            write!(stream, "HTTP/1.1 404 X\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}")
                .unwrap();
        });
        // The server in use answers nothing: asking it would fail.
        let dir = std::env::temp_dir().join(format!("fliks-tv-{}-code", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.json"), r#"{"server":"http://127.0.0.1:1"}"#).unwrap();
        let client = Client::open(dir.join("session.json")).unwrap();
        let pairing = Pairing { pairing_id: "p".into(), code: "1234".into(), expires_in: 60 };
        let page = CodePage { pairing: Some((pairing, Instant::now(), asked)), ..CodePage::default() };
        let answer = page.status().unwrap()(&client);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(answer, Ok(PairingStatus::Over)));
    }
}
