//! Setting up from a phone, and the first page: a remote, or that phone.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use fliks_core::api::{Approval, Client};
use fliks_core::focus::Key;
use fliks_setup::{Code, Fault, Progress, Status, Step};
use fliks_system::input::Event;
use slint::{ComponentHandle, Timer, TimerMode, VecModel};

use super::learn::teach_unknown;
use super::remote_search::{RemoteSearch, Searches};
use super::{Cmd, Cx, Page};
use crate::draw::sync;
use crate::first_start::Step as FirstStep;
use crate::system::System;
use crate::{AppWindow, PhoneData, PhoneFault, PhoneLine, PhoneView, Screen};

/// Set-ups asked of the worker, which owns the running one: true starts anew, false stops.
type Orders = Sender<bool>;
/// The one thread that sets up, shared by the phone pages.
pub type Worker = Rc<(Orders, Receiver<Started>)>;
pub type Started = Result<(Receiver<Status>, Option<Receiver<Approval>>), Fault>;

/// Made-up statuses for the dev script.
#[cfg(feature = "dev")]
fn sample(which: &str) -> Status {
    use Fault as F;
    use Progress::{Done, Failed, Running, Waiting};
    let code = |c: &str| Code(c.into());
    let mut s =
        Status { name: "Fliks Box 4F2A".into(), check: code("4821"), ethernet: which == "cable", wifi: Some("Maison".into()), ..blank() };
    (s.step, s.progress, s.error) = match which {
        "code" => (Step::PairingCode(code("305871"), Instant::now() + Duration::from_secs(30)), s.progress, None),
        "refusing" => (Step::Waiting, s.progress, Some(F::TooManyCodes)),
        "connected" => (Step::Connected, s.progress, None),
        "badtry" => (Step::Connected, s.progress, Some(F::WrongPassword)),
        "joining" | "cable" => (Step::Joining, [Running, Waiting, Waiting], None),
        "checking" => (Step::Checking, [Done, Running, Waiting], None),
        "lost" => (Step::Checking, [Done, Running, Waiting], Some(F::PhoneLost)),
        "approval" => (Step::Approval(code("")), [Done, Done, Running], None),
        "fail" => (Step::Connected, [Failed(F::WrongPassword), Waiting, Waiting], Some(F::WrongPassword)),
        "fail-server" => (Step::Connected, [Done, Failed(F::ServerUnreachable), Waiting], Some(F::ServerUnreachable)),
        "fail-code" => (Step::Connected, [Done, Done, Failed(F::CodeExpired)], Some(F::CodeExpired)),
        "done" => (Step::Done, [Done; 3], None),
        "timeout" => (Step::Stopped, s.progress, Some(F::TimedOut)),
        "unavailable" => (Step::Stopped, s.progress, Some(F::Unavailable)),
        _ => (Step::Waiting, s.progress, None),
    };
    s
}

/// Before the first status.
fn blank() -> Status {
    Status {
        step: Step::Waiting,
        error: None,
        name: String::new(),
        check: Code(String::new()),
        chosen: None,
        ethernet: false,
        wifi: None,
        progress: [Progress::Waiting; 3],
    }
}

fn fault(fault: Option<Fault>) -> PhoneFault {
    match fault {
        None => PhoneFault::None,
        Some(Fault::WrongPassword) => PhoneFault::WrongPassword,
        Some(Fault::NetworkNotFound) => PhoneFault::NetworkNotFound,
        Some(Fault::NoAddress) => PhoneFault::NoAddress,
        Some(Fault::JoinFailed) => PhoneFault::JoinFailed,
        Some(Fault::ServerUnreachable) => PhoneFault::ServerUnreachable,
        Some(Fault::CodeExpired) => PhoneFault::CodeExpired,
        Some(Fault::Version) => PhoneFault::Version,
        Some(Fault::NoSpace) => PhoneFault::NoSpace,
        Some(Fault::DownloadFailed) => PhoneFault::DownloadFailed,
        Some(Fault::StartFailed) => PhoneFault::StartFailed,
        Some(Fault::PhoneLost) => PhoneFault::PhoneLost,
        Some(Fault::TooManyCodes) => PhoneFault::TooManyCodes,
        Some(Fault::TimedOut) => PhoneFault::TimedOut,
        Some(Fault::Unavailable) => PhoneFault::Unavailable,
    }
}

/// "Done" is read for a while, and never left before the sign-in it announces.
fn may_leave(done_for: Duration, signing_in: bool) -> bool {
    done_for >= Duration::from_secs(3) && !signing_in
}

/// Starting and stopping wait on Bluetooth: one thread does both, so the old setup is off the air before the next.
fn worker(sys: Arc<dyn System>, client: Arc<Client>) -> (Orders, Receiver<Started>) {
    let (orders, inbox) = channel();
    let (outbox, started) = channel();
    std::thread::spawn(move || {
        let mut running = None;
        for start in inbox {
            drop(running.take());
            if start {
                let answer = sys.phone_setup(client.clone()).map(|(setup, statuses)| {
                    let approvals = running.insert(setup).approvals();
                    (statuses, approvals)
                });
                let _ = outbox.send(answer);
            }
        }
    });
    (orders, started)
}

pub struct PhonePage {
    status: Status,
    /// The focused button, when there are two.
    at: usize,
    digits: Rc<VecModel<slint::SharedString>>,
    check: Rc<VecModel<slint::SharedString>>,
    lines: Rc<VecModel<PhoneLine>>,
    timer: Timer,
    /// When the last screen appeared.
    done: Option<Instant>,
    /// The real setup; none for the dev script.
    worker: Option<Worker>,
    statuses: Option<Receiver<Status>>,
    approvals: Option<Receiver<Approval>>,
    /// A remote is looked for while no phone is engaged: the box may have no other way out.
    remote: RemoteSearch,
    ticks: u32,
    /// The step it stands for: `Remote` also looks for one, as no control works yet.
    step: FirstStep,
}

impl PhonePage {
    pub fn new(step: FirstStep, cx: &mut Cx) -> Self {
        let shared = cx.phone.get_or_insert_with(|| Rc::new(worker(cx.sys.clone(), cx.client.clone())));
        Self { worker: Some(shared.clone()), ..Self::of(step, blank()) }
    }

    #[cfg(feature = "dev")]
    pub fn dev(which: &str) -> Self {
        Self::of(if which == "remote" { FirstStep::Remote } else { FirstStep::Choose }, sample(which))
    }

    fn of(step: FirstStep, status: Status) -> Self {
        Self {
            status,
            at: 0,
            digits: Rc::default(),
            check: Rc::default(),
            lines: Rc::default(),
            timer: Timer::default(),
            done: None,
            worker: None,
            statuses: None,
            approvals: None,
            remote: RemoteSearch::default(),
            ticks: 0,
            step,
        }
    }

    fn order(&mut self, start: bool) {
        if let Some((orders, started)) = self.worker.as_deref() {
            (self.statuses, self.approvals) = (None, None);
            self.status = blank();
            // What an earlier start answered is of no use any more.
            started.try_iter().for_each(drop);
            let _ = orders.send(start);
        }
    }

    /// Takes in what the setup says.
    fn listen(&mut self, cx: &mut Cx) {
        match self.worker.as_ref().and_then(|w| w.1.try_recv().ok()) {
            Some(Ok((statuses, approvals))) => (self.statuses, self.approvals) = (Some(statuses), approvals),
            Some(Err(fault)) => self.status = Status { step: Step::Stopped, error: Some(fault), ..blank() },
            None => {}
        }
        if let Some(status) = self.statuses.as_ref().and_then(|s| s.try_iter().last()) {
            self.status = status;
        }
        // After the statuses: the approval is sent before `Done` is said.
        if let Some(approval) = self.approvals.as_ref().and_then(|a| a.try_recv().ok()) {
            cx.cmds.push(Cmd::PhoneApproved(approval));
        }
        if self.status.step == Step::Done && self.done.is_none() {
            self.done = Some(Instant::now());
            if let Some(chosen) = self.status.chosen.take() {
                cx.prefs.settings.language = Some(if chosen.lang.starts_with("fr") { "fr" } else { "en" }.into());
                cx.prefs.settings.name = Some(chosen.name);
                cx.prefs.apply_language();
                cx.save_prefs();
            }
        }
    }

    /// The setup ends with this page: the next one may need the radio.
    fn leave(&mut self, cx: &mut Cx) {
        // The next step asks who is signed in: the timer leaves once that is known.
        if cx.signing_in {
            return;
        }
        if self.status.step != Step::Done {
            self.order(false);
        }
        self.remote.stop();
        cx.cmds.push(if self.status.step == Step::Done { Cmd::Setup } else { Cmd::Next(self.step) });
    }

    fn view(&self) -> PhoneView {
        let failed = self.status.progress.iter().any(|p| matches!(p, Progress::Failed(_)));
        match self.status.step {
            Step::Waiting if self.can_restart() => PhoneView::Stopped,
            Step::Waiting | Step::Stopped if self.step == FirstStep::Remote && !self.can_restart() => PhoneView::Remote,
            Step::Waiting if !failed => PhoneView::Waiting,
            Step::PairingCode(..) => PhoneView::Code,
            Step::Connected if !failed => PhoneView::Connected,
            Step::Waiting | Step::Connected | Step::Joining | Step::Checking | Step::Approval(_) => PhoneView::Progress,
            Step::Done => PhoneView::Done,
            Step::Stopped => PhoneView::Stopped,
        }
    }

    /// Stopped, or refusing phones: it can start again, unless there is no Bluetooth to do it with.
    fn can_restart(&self) -> bool {
        match self.status.step {
            Step::Waiting => self.status.error == Some(Fault::TooManyCodes),
            Step::Stopped => self.status.error != Some(Fault::Unavailable),
            _ => false,
        }
    }

    /// Follows the setup, counts the code down, then leaves the last screen by itself.
    fn tick(&mut self, cx: &mut Cx) {
        if cx.id != cx.top {
            return;
        }
        self.listen(cx);
        if self.worker.is_some() {
            self.ticks += 1;
            if !matches!(self.view(), PhoneView::Remote | PhoneView::Stopped) {
                // The search would get in the phone's way.
                self.remote.stop();
            } else if self.step == FirstStep::Remote && self.ticks % 4 == 1 {
                self.remote.poll::<Self>(cx);
            }
            // The adapter of a box may come after the app.
            if self.view() == PhoneView::Remote && self.status.step == Step::Stopped && self.ticks.is_multiple_of(40) {
                self.order(true);
            }
        }
        if self.done.is_some_and(|at| may_leave(at.elapsed(), cx.signing_in)) {
            self.leave(cx);
        }
    }
}

impl Searches for PhonePage {
    fn remote(&mut self) -> &mut RemoteSearch {
        &mut self.remote
    }

    fn paired(&mut self, cx: &mut Cx) {
        self.leave(cx);
    }
}

impl Page for PhonePage {
    fn screen(&self) -> Screen {
        Screen::Phone
    }

    fn load(&mut self, cx: &mut Cx) {
        // Signed in by a phone already: only a remote is missing.
        if !cx.client.signed_in() {
            self.order(true);
        }
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_millis(250), Self::tick);
    }

    /// Back from the remote's way.
    fn returned(&mut self, _changed: bool, _cx: &mut Cx) {
        self.order(true);
    }

    fn input(&mut self, event: &Event, cx: &mut Cx) -> bool {
        // Only on the first start, and never over a phone that is setting up.
        self.step == FirstStep::Remote && matches!(self.status.step, Step::Waiting | Step::Stopped) && teach_unknown(event, cx)
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => {
                // The worker outlives the page: the setup is stopped by hand. The first page has nothing to go back to.
                if self.step != FirstStep::Remote {
                    self.order(false);
                }
                cx.cmds.push(Cmd::Back);
            }
            Key::Left => self.at = 0,
            Key::Right if self.can_restart() => self.at = 1,
            Key::Ok if self.can_restart() && self.at == 0 => self.order(true),
            Key::Ok if self.status.step == Step::Done || self.status.remote_allowed() => self.leave(cx),
            _ => {}
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let data = window.global::<PhoneData>();
        let status = &self.status;
        let code = match &status.step {
            Step::PairingCode(code, until) => {
                data.set_seconds(until.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as i32);
                code.0.as_str()
            }
            _ => "",
        };
        let boxes = |code: &str| code.chars().map(|d| d.to_string().into()).collect();
        sync(&self.digits, boxes(code));
        sync(&self.check, boxes(&status.check.0));
        let lines = status.progress.iter().map(|p| match *p {
            Progress::Waiting => PhoneLine { running: false, done: false, fault: PhoneFault::None },
            Progress::Running => PhoneLine { running: true, done: false, fault: PhoneFault::None },
            Progress::Done => PhoneLine { running: false, done: true, fault: PhoneFault::None },
            Progress::Failed(f) => PhoneLine { running: false, done: false, fault: fault(Some(f)) },
        });
        sync(&self.lines, lines.collect());
        data.set_view(self.view());
        data.set_digits(self.digits.clone().into());
        data.set_lines(self.lines.clone().into());
        data.set_name(status.name.as_str().into());
        data.set_check(self.check.clone().into());
        data.set_wifi(status.wifi.as_deref().unwrap_or_default().into());
        data.set_ethernet(status.ethernet);
        data.set_approval(matches!(status.step, Step::Approval(_)));
        data.set_error(fault(status.error));
        data.set_remote(status.remote_allowed());
        data.set_restart(self.can_restart());
        data.set_note(self.remote.note);
        data.set_remote_name(self.remote.target.as_ref().map(|d| d.name.as_str()).unwrap_or_default().into());
        data.set_passkey(self.remote.code.as_str().into());
        data.set_at(self.at as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_screen_waits_for_the_sign_in() {
        let long = Duration::from_secs(60);
        assert!(!may_leave(long, true));
        assert!(may_leave(long, false));
        assert!(!may_leave(Duration::from_secs(1), false));
    }
}
