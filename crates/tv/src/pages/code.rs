use std::rc::Rc;
use std::time::{Duration, Instant};

use fliks_core::api::{Pairing, PairingStatus};
use fliks_core::focus::Key;
use slint::{ComponentHandle, SharedString, Timer, TimerMode, VecModel};

use super::{Cmd, Cx, Page};
use crate::draw::{minutes, sync};
use crate::{AppWindow, CodeData, Screen};

/// Quick sign-in: a code to approve on another device.
#[derive(Default)]
pub struct CodePage {
    pairing: Option<(Pairing, Instant)>,
    busy: bool,
    poll: Timer,
    digits: Rc<VecModel<SharedString>>,
}

impl CodePage {
    fn ask(&mut self, cx: &mut Cx) {
        self.busy = true;
        self.pairing = None;
        let name = cx.prefs.name().to_string();
        cx.fetch(
            move |c| c.pairing_request(&name),
            |page: &mut Self, _, pairing: Pairing| {
                let end = Instant::now() + Duration::from_secs(pairing.expires_in);
                page.pairing = Some((pairing, end));
                page.busy = false;
            },
        );
    }

    fn poll(&mut self, cx: &mut Cx) {
        let (false, Some((pairing, end))) = (self.busy, &self.pairing) else { return };
        if Instant::now() >= *end {
            return self.ask(cx);
        }
        let pairing = pairing.pairing_id.clone();
        self.busy = true;
        cx.fetch(
            move |c| c.pairing_status(&pairing),
            |page: &mut Self, cx, status| {
                match status {
                    // Still busy: nothing is left to ask.
                    PairingStatus::Approved(approval) => cx.cmds.push(Cmd::Approved(approval)),
                    PairingStatus::Over => page.ask(cx),
                    PairingStatus::Pending => page.busy = false,
                }
            },
        );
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
        cx.after(&self.poll, TimerMode::Repeated, Duration::from_secs(2), Self::poll);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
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
        let left = self.pairing.as_ref().map_or(0.0, |(_, end)| end.saturating_duration_since(Instant::now()).as_secs_f64());
        data.set_minutes(minutes(left));
        data.set_name(cx.prefs.name().into());
    }

    fn code(&self) -> Option<&str> {
        self.pairing.as_ref().map(|(p, _)| p.code.as_str())
    }
}
