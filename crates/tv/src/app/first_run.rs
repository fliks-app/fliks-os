//! The app's side of the first start: what is in place already, and the page of the missing step.

use super::{App, with};
use crate::Transition;
use crate::first_start::{self, Facts, Step};
use crate::pages::{AddressPage, CodePage, LanguagePage, NetworkStep, Page, PhonePage, WelcomePage};
use crate::system::controls;

impl App {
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
            Some(Step::Choose) => Box::new(PhonePage::new(&self.cx)),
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
