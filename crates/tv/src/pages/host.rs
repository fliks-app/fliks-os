//! Making this box a server: brought, started, then its first account created from a phone.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use fliks_core::api::Client;
use fliks_core::focus::Key;
use fliks_system::hosting::{self, Own};
use fliks_system::updates::{Reason, State};
use slint::{ComponentHandle, Image, Rgb8Pixel, SharedPixelBuffer, Timer, TimerMode};

use super::{Cmd, Cx, Page};
use crate::system::System;
use crate::{AppWindow, HostData, HostView, Screen, Title};

/// The first start creates the database: minutes on a slow card.
const START: Duration = Duration::from_secs(20 * 60);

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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Downloading(u8),
    Installing,
    /// On the box, and has to be turned on.
    Off,
    Starting,
    /// Waits for its first account.
    Ready,
    /// It has accounts: sign in.
    Known,
    Failed(Title),
}

fn phase(seen: &Seen) -> Phase {
    let Some(own) = &seen.own else { return Phase::Failed(Title::HostUnavailable) };
    match (own.installed, own.on, seen.awaits) {
        (true, false, _) => Phase::Off,
        (true, true, None) => Phase::Starting,
        (true, true, Some(true)) => Phase::Ready,
        (true, true, Some(false)) => Phase::Known,
        (false, ..) => match seen.brought {
            State::Downloading(percent) => Phase::Downloading(percent),
            State::Ready | State::Installing => Phase::Installing,
            State::Failed(reason) => Phase::Failed(match reason {
                Reason::Space => Title::UpdateNoSpace,
                Reason::SystemOld => Title::HostBoxOld,
                Reason::NoSource => Title::HostNoInternet,
                _ => Title::UpdateDownloadFailed,
            }),
            State::Unknown | State::Current | State::Available | State::Checking => Phase::Downloading(0),
        },
    }
}

#[derive(Default)]
pub struct HostPage {
    phase: Option<Phase>,
    code: String,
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
        let mut now = phase(&seen);
        if now == Phase::Off {
            self.started = true;
            self.look(cx, |sys| {
                sys.host(true);
            });
            now = Phase::Starting;
        }
        if now != Phase::Starting {
            self.since = None;
        } else if self.since.get_or_insert_with(Instant::now).elapsed() > START {
            now = Phase::Failed(Title::HostNotStarting);
        }
        self.code = seen.own.map(|o| o.code).unwrap_or_default();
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
                // Nobody has an account on it yet: it does not stay on for nothing.
                if self.started && !self.settings {
                    let (sys, client) = (cx.sys.clone(), cx.client.clone());
                    std::thread::spawn(move || client.awaits_admin(hosting::URL).ok() != Some(false) && sys.host(false));
                }
                cx.cmds.push(Cmd::Back);
            }
            (Key::Ok, Some(Phase::Failed(_))) if !self.busy => {
                (self.phase, self.since) = (None, None);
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
            None => (HostView::Downloading, 0, Title::None),
            Some(Phase::Downloading(percent)) => (HostView::Downloading, percent, Title::None),
            Some(Phase::Installing) => (HostView::Installing, 0, Title::None),
            Some(Phase::Known) if self.settings => (HostView::Address, 0, Title::None),
            Some(Phase::Off | Phase::Starting | Phase::Known) => (HostView::Starting, 0, Title::None),
            Some(Phase::Ready) => (HostView::Ready, 0, Title::None),
            Some(Phase::Failed(reason)) => (HostView::Failed, 0, reason),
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

    fn seen(installed: bool, on: bool, brought: State, awaits: Option<bool>) -> Seen {
        Seen { own: Some(Own { installed, on, code: String::new() }), brought, awaits, address: None }
    }

    #[test]
    fn each_step_follows_what_the_box_says() {
        let of = |installed, on, brought, awaits| phase(&seen(installed, on, brought, awaits));
        assert_eq!(of(false, false, State::Unknown, None), Phase::Downloading(0));
        assert_eq!(of(false, false, State::Downloading(45), None), Phase::Downloading(45));
        assert_eq!(of(false, false, State::Installing, None), Phase::Installing);
        assert_eq!(of(false, false, State::Failed(Reason::Space), None), Phase::Failed(Title::UpdateNoSpace));
        assert_eq!(of(true, false, State::Current, None), Phase::Off);
        assert_eq!(of(true, true, State::Current, None), Phase::Starting);
        assert_eq!(of(true, true, State::Current, Some(true)), Phase::Ready);
        assert_eq!(of(true, true, State::Current, Some(false)), Phase::Known);
        // An update that failed later says nothing of a server that runs.
        assert_eq!(of(true, true, State::Failed(Reason::Download), Some(true)), Phase::Ready);
    }

    #[test]
    fn a_box_without_the_helper_cannot_host() {
        assert_eq!(phase(&Seen { own: None, ..seen(false, false, State::Unknown, None) }), Phase::Failed(Title::HostUnavailable));
    }

    #[test]
    fn the_address_becomes_a_picture() {
        let picture = picture("http://192.168.100.200:4848").unwrap();
        assert!(picture.size().width >= 21 && picture.size().width == picture.size().height);
    }
}
