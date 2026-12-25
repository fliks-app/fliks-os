//! Making this box a server: brought, started, then its first account created from a phone.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use fliks_core::api::Client;
use fliks_core::focus::Key;
use fliks_system::hosting::{self, Own, Phase, Step};
use fliks_system::updates::{Reason, State};
use slint::{ComponentHandle, Image, Rgb8Pixel, SharedPixelBuffer, Timer, TimerMode};

use super::{Cmd, Cx, Page};
use crate::system::System;
use crate::{AppWindow, HostData, HostView, Screen, Title};

/// The first start creates the database, and a power cut has it repaired: minutes on a slow card.
pub(super) const START: Duration = Duration::from_secs(20 * 60);

/// One look at the box.
struct Seen {
    /// `None`: this box cannot host.
    own: Option<Own>,
    brought: State,
    /// Whether the server still waits for its first account; `None` until it answers.
    awaits: Option<bool>,
    address: Option<Ipv4Addr>,
}

impl Seen {
    fn look(sys: &dyn System, client: &Client) -> Self {
        let own = sys.own_server();
        let on = own.as_ref().is_some_and(|o| o.on);
        Self {
            brought: sys.server_updates().read().state,
            awaits: on.then(|| client.awaits_admin(hosting::URL).ok()).flatten(),
            address: sys.network().ok().and_then(|n| n.address()),
            own,
        }
    }
}

fn reason(phase: Phase) -> Title {
    match phase {
        Phase::Unavailable => Title::HostUnavailable,
        Phase::NotBrought(Reason::Space) => Title::UpdateNoSpace,
        Phase::NotBrought(Reason::SystemOld) => Title::HostBoxOld,
        Phase::NotBrought(Reason::NoSource) => Title::HostNoInternet,
        Phase::NotBrought(_) => Title::UpdateDownloadFailed,
        _ => Title::None,
    }
}

#[derive(Default)]
pub struct HostPage {
    phase: Option<Phase>,
    code: String,
    step: Step,
    address: String,
    /// What the picture was drawn for.
    drawn: String,
    picture: Image,
    timer: Timer,
    busy: bool,
    since: Option<Instant>,
    /// Opened from the settings: it shows where the server is, and changes nothing else.
    settings: bool,
    /// Turned on by this page.
    started: bool,
    /// It should have started long ago.
    late: bool,
}

impl HostPage {
    pub fn from_settings() -> Self {
        Self { settings: true, ..Self::default() }
    }

    /// Does `act`, then looks at the box.
    fn look(&mut self, cx: &mut Cx, act: impl FnOnce(&dyn System) + Send + 'static) {
        self.busy = true;
        let (sys, client) = (cx.sys.clone(), cx.client.clone());
        cx.run(
            move || {
                act(sys.as_ref());
                Seen::look(sys.as_ref(), &client)
            },
            Self::seen,
        );
    }

    fn poll(&mut self, cx: &mut Cx) {
        if !self.busy && cx.id == cx.top {
            self.look(cx, |_| {});
        }
    }

    fn seen(&mut self, cx: &mut Cx, seen: Seen) {
        self.busy = false;
        let mut now = hosting::phase(seen.own.as_ref(), seen.brought, seen.awaits);
        if now == Phase::Off {
            self.started = true;
            self.look(cx, |sys| {
                sys.host(true);
            });
            now = Phase::Starting;
        }
        if now != Phase::Starting {
            (self.since, self.late) = (None, false);
        } else if self.since.get_or_insert_with(Instant::now).elapsed() > START {
            self.late = true;
        }
        let own = seen.own.unwrap_or_default();
        (self.code, self.step) = (own.code, own.step);
        self.address = seen.address.map(|a| format!("http://{a}:{}", hosting::PORT)).unwrap_or_default();
        self.phase = Some(now);
        if now == Phase::Known && !self.settings && cx.id == cx.top {
            self.timer.stop();
            cx.cmds.push(match cx.client.use_server(hosting::URL.into()) {
                Ok(()) => Cmd::Pair,
                Err(_) => Cmd::ActionFailed,
            });
        }
    }
}

/// Black on white, whatever the theme: phones read that best. The white around it is drawn by the page.
fn picture(text: &str) -> Option<Image> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let size = code.size();
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(size as u32, size as u32);
    let places = (0..size).flat_map(|y| (0..size).map(move |x| (x, y)));
    for (pixel, (x, y)) in pixels.make_mut_slice().iter_mut().zip(places) {
        *pixel = if code.get_module(x, y) { Rgb8Pixel::new(0, 0, 0) } else { Rgb8Pixel::new(255, 255, 255) };
    }
    Some(Image::from_rgb8(pixels))
}

impl Page for HostPage {
    fn screen(&self) -> Screen {
        Screen::Host
    }

    fn load(&mut self, cx: &mut Cx) {
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(2), Self::poll);
        self.look(cx, |sys| {
            if sys.own_server().is_some_and(|own| !own.installed) {
                let _ = sys.server_updates().install_now();
            }
        });
    }

    /// Back from the sign-in, which this page would open again.
    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        match self.phase {
            Some(Phase::Known) if !self.settings => cx.cmds.push(Cmd::Back),
            _ => self.load(cx),
        }
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match (key, self.phase) {
            (Key::Back, _) => {
                // Nobody took it: it does not stay on for nothing. What is still being prepared goes on behind.
                if self.started && !self.settings && self.phase == Some(Phase::Ready) {
                    let (sys, client) = (cx.sys.clone(), cx.client.clone());
                    std::thread::spawn(move || client.awaits_admin(hosting::URL).ok() != Some(false) && sys.host(false));
                }
                cx.cmds.push(Cmd::Back);
            }
            (Key::Ok, Some(phase)) if !self.busy && (self.late || reason(phase) != Title::None) => {
                (self.phase, self.since, self.late) = (None, None, false);
                self.look(cx, |sys| match sys.own_server() {
                    Some(own) if own.installed => {
                        sys.host(false);
                        sys.host(true);
                    }
                    _ => {
                        let _ = sys.server_updates().retry();
                        let _ = sys.server_updates().install_now();
                    }
                });
            }
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let data = window.global::<HostData>();
        let (view, percent, reason) = match self.phase {
            _ if self.late => (HostView::Failed, 0, Title::HostNotStarting),
            None => (HostView::Downloading, 0, Title::None),
            Some(Phase::Downloading(percent)) => (HostView::Downloading, percent, Title::None),
            Some(Phase::Installing) => (HostView::Installing, 0, Title::None),
            Some(Phase::Known) if self.settings => (HostView::Address, 0, Title::None),
            Some(Phase::Starting) if self.step == Step::Creating => (HostView::Creating, 0, Title::None),
            Some(Phase::Starting) if self.step == Step::Writing => (HostView::Writing, 0, Title::None),
            Some(Phase::Off | Phase::Starting | Phase::Known) => (HostView::Starting, 0, Title::None),
            Some(Phase::Ready) => (HostView::Ready, 0, Title::None),
            Some(failed @ (Phase::Unavailable | Phase::NotBrought(_))) => (HostView::Failed, 0, reason(failed)),
        };
        if self.drawn != self.address {
            self.picture = picture(&self.address).unwrap_or_default();
            self.drawn = self.address.clone();
        }
        data.set_view(view);
        data.set_percent(percent.into());
        data.set_reason(reason);
        data.set_address(self.address.as_str().into());
        data.set_code(self.code.as_str().into());
        data.set_picture(self.picture.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_becomes_a_picture() {
        let picture = picture("http://192.168.100.200:4848").unwrap();
        assert!(picture.size().width >= 21 && picture.size().width == picture.size().height);
    }
}
