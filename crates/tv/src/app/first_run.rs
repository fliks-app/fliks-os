//! The app's side of the first start: what is in place already, and the page of the missing step.

use std::time::Duration;

use fliks_system::device;
use fliks_system::remotes::DeviceId;
use fliks_system::tvs::{Offer, Tv};
use slint::Timer;

use super::{App, with};
use crate::first_start::{self, Facts, Step};
use crate::pages::{
    AddressPage, CodePage, EntryPage, LanguagePage, NetworkStep, Page, PhonePage, TvAppsPage, WaysPage, WelcomePage, known_remote,
};
use crate::system::controls;
use crate::{Screen, Title, Transition};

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
            let paired = known_remote(&devices);
            let _ = slint::invoke_from_event_loop(move || {
                with(move |a| {
                    let waiting = |s| matches!(s, Screen::Welcome | Screen::Phone);
                    if a.playing.is_none() && a.confirm.is_none() && a.nav.top().is_some_and(|e| !waiting(e.page.screen())) {
                        a.open(Box::new(WelcomePage::new(paired)), Transition::Forward);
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
        let (language, named) = (self.cx.prefs.settings.language.is_some(), self.cx.prefs.settings.name.is_some());
        let settings = &self.cx.prefs.settings;
        let offers = !settings.tv_apps.offered && settings.tv(Offer::Apps).is_none();
        std::thread::spawn(move || {
            let devices = sys.bluetooth().map(|s| s.devices).unwrap_or_default();
            let signed_in = client.signed_in();
            let tvs = if offers && signed_in { sys.find_tvs(Offer::Apps) } else { Vec::new() };
            let facts = Facts {
                phone: sys.phone_offered(),
                control: !controls(&devices, &sys.inputs(), &heard).is_empty(),
                language,
                named,
                online: sys.network().is_ok_and(|n| n.active.is_some()),
                host: sys.own_server().is_some(),
                server: client.server().is_some(),
                signed_in,
                tv: !tvs.is_empty(),
            };
            let _ = slint::invoke_from_event_loop(move || with(|a| a.step(after, facts, tvs)));
        });
    }

    pub(super) fn step(&mut self, after: Option<Step>, facts: Facts, tvs: Vec<Tv>) {
        self.advancing = false;
        let page: Box<dyn Page> = match first_start::next(after, facts) {
            Some(Step::Remote) => Box::new(PhonePage::new(Step::Remote, &mut self.cx)),
            Some(Step::Choose) => Box::new(WaysPage::new(Step::Choose)),
            Some(Step::Language) => Box::new(LanguagePage::default()),
            Some(Step::Name) => {
                // Without the board's number, which only tells apart boxes that have no name yet.
                let name = device::product().unwrap_or_else(|| self.cx.prefs.name().into());
                Box::new(EntryPage::new(Title::NameBox, &name))
            }
            Some(Step::Network) => Box::new(NetworkStep::new(true)),
            Some(step @ (Step::Place | Step::Server)) => {
                let page = || -> Box<dyn Page> {
                    if step == Step::Place { Box::new(WaysPage::new(Step::Place)) } else { Box::new(AddressPage::new("")) }
                };
                // The network step was skipped: it goes underneath, so that Back leads to it.
                if !matches!(after, Some(Step::Network | Step::Place)) {
                    let network = Box::new(NetworkStep::new(true));
                    if after.is_none() {
                        self.reset(network);
                    } else {
                        self.open(network, Transition::Forward);
                    }
                    return self.open(page(), Transition::Fade);
                }
                page()
            }
            Some(Step::SignIn) => Box::new(CodePage::default()),
            // Nothing to go back to: the box is set up.
            Some(Step::TvApps) => return self.reset(Box::new(TvAppsPage::setup(tvs))),
            None => {
                self.offered_tv_apps();
                return self.go_home();
            }
        };
        // The first one replaces the wait, so that Back has nowhere to fall to.
        if after.is_none() {
            self.reset(page);
        } else {
            self.open(page, Transition::Forward);
        }
    }

    /// Once: found or not, the settings have them from now on.
    fn offered_tv_apps(&mut self) {
        if !std::mem::replace(&mut self.cx.prefs.settings.tv_apps.offered, true) {
            self.cx.save_prefs();
        }
    }

    /// The server in use stays until another one is found.
    pub(super) fn change_server(&mut self) {
        let old = self.cx.client.server().unwrap_or_default();
        self.open(Box::new(AddressPage::new(&old)), Transition::Forward);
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
