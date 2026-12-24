//! The app's side of the first start: what is in place already, and the page of the missing step.

use std::time::Duration;

use fliks_system::bluetooth as bt;
use fliks_system::remotes::DeviceId;
use slint::Timer;

use super::{App, with};
use crate::first_start::{self, Facts, Step};
use crate::pages::{AddressPage, CodePage, LanguagePage, NetworkStep, Page, PhonePage, WelcomePage};
use crate::system::controls;
use crate::{Screen, Transition};

/// How long a set-up box waits for a control before it looks for a remote.
const NO_REMOTE: Duration = Duration::from_secs(60);

impl App {
    /// A TV whose own remote has worked once is a way to control for good.
    pub(super) fn note_tv_remote(&self, id: DeviceId) {
        if self.cx.prefs.settings.tv_remote {
            return;
        }
        let sys = self.cx.sys.clone();
        std::thread::spawn(move || {
            if sys.inputs().iter().any(|i| i.cec && i.id == id) {
                let _ = slint::invoke_from_event_loop(|| {
                    with(|a| {
                        a.cx.prefs.settings.tv_remote = true;
                        a.cx.save_prefs();
                    });
                });
            }
        });
    }

    /// A remote lost or replaced has no way to Settings. Once per start: a resting one disconnects too.
    pub(super) fn watch_remote(&self) {
        Timer::single_shot(NO_REMOTE, || with(App::look_for_remote));
    }

    fn look_for_remote(&mut self) {
        let (sys, heard) = (self.cx.sys.clone(), self.cx.heard.clone());
        std::thread::spawn(move || {
            let devices = sys.bluetooth().map(|s| s.devices).unwrap_or_default();
            if !controls(&devices, &sys.inputs(), &heard).is_empty() {
                return;
            }
            let paired = devices.iter().any(|d| d.paired && d.kind == bt::Kind::Remote);
            let _ = slint::invoke_from_event_loop(move || {
                with(move |a| {
                    let waiting = |s| matches!(s, Screen::Welcome | Screen::Phone);
                    if a.playing.is_none() && a.nav.top().is_some_and(|e| !waiting(e.page.screen())) {
                        a.open(Box::new(WelcomePage::again(paired)), Transition::Forward);
                    }
                });
            });
        });
    }

    /// Looks at what is already in place, off the UI thread, then opens the step after `after`.
    pub(super) fn advance(&mut self, after: Option<Step>) {
        if std::mem::replace(&mut self.advancing, true) {
            return;
        }
        let (sys, client, heard) = (self.cx.sys.clone(), self.cx.client.clone(), self.cx.heard.clone());
        let language = self.cx.prefs.settings.language.is_some();
        std::thread::spawn(move || {
            let devices = sys.bluetooth().map(|s| s.devices).unwrap_or_default();
            let facts = Facts {
                phone: sys.phone_offered(),
                control: !controls(&devices, &sys.inputs(), &heard).is_empty(),
                language,
                online: sys.network().is_ok_and(|n| n.active.is_some()),
                server: client.server().is_some(),
                signed_in: client.signed_in(),
            };
            let _ = slint::invoke_from_event_loop(move || with(|a| a.step(after, facts)));
        });
    }

    pub(super) fn step(&mut self, after: Option<Step>, facts: Facts) {
        self.advancing = false;
        let page: Box<dyn Page> = match first_start::next(after, facts) {
            Some(Step::Choose) => Box::new(PhonePage::new(&mut self.cx)),
            Some(Step::Remote) => Box::new(WelcomePage::default()),
            Some(Step::Language) => Box::new(LanguagePage::default()),
            Some(Step::Network) => Box::new(NetworkStep::new(true)),
            Some(Step::Server) => {
                // The network step was skipped: it goes underneath, so that Back leads to it.
                if after != Some(Step::Network) {
                    let network = Box::new(NetworkStep::new(true));
                    if after.is_none() {
                        self.reset(network);
                    } else {
                        self.open(network, Transition::Forward);
                    }
                    return self.open(Box::new(AddressPage::new("")), Transition::Fade);
                }
                Box::new(AddressPage::new(""))
            }
            Some(Step::SignIn) => Box::new(CodePage::default()),
            None => return self.go_home(),
        };
        // The first one replaces the wait, so that Back has nowhere to fall to.
        if after.is_none() {
            self.reset(page);
        } else {
            self.open(page, Transition::Forward);
        }
    }

    pub(super) fn change_server(&mut self) {
        let old = self.cx.client.server().unwrap_or_default();
        // The accounts of the old server stay: Back leads to them.
        if !self.cx.client.accounts().is_empty() {
            return self.open(Box::new(AddressPage::new(old.trim_start_matches("http://"))), Transition::Forward);
        }
        match self.cx.client.forget_server() {
            // Above the network, so that Back leads to it.
            Ok(()) => {
                self.reset(Box::new(NetworkStep::new(true)));
                self.open(Box::new(AddressPage::new(old.trim_start_matches("http://"))), Transition::Fade);
            }
            Err(_) => self.show_toast(2),
        }
    }

    /// Dev script only: the fake backend's levers and the phone screens.
    #[cfg(feature = "dev")]
    pub fn dev(&mut self, command: &str, arg: &str) {
        if command != "phone" {
            return self.cx.sys.command(command, arg);
        }
        self.open(Box::new(PhonePage::dev(arg)), Transition::Forward);
    }
}
