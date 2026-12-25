//! The setup itself: one thread for the phone, the pairing and what the TV shows. It never waits on the server.

use std::fs::File;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fliks_core::api::{Approval, Client};
use fliks_system::hosting::Host;
use fliks_system::network::{Network, Security};

use crate::gatt::{OnAir, Shared, lock};
use crate::job::{self, Job};
use crate::protocol::{self, Command, Fault, Net, Stage, State};
use crate::{Chosen, Code, Config, Progress, Status, Step, Timing};

/// Pairing codes shown before the box refuses new phones.
const CODES: u8 = 5;

pub enum Event {
    Write(Vec<u8>),
    /// A device reads the state: it is paired.
    Read(String),
    /// A device is pairing: its code to show.
    Pairing(String, u32),
    PairingCancelled,
    Job(u32, job::Progress),
    Stop,
}

struct Passkey {
    device: String,
    code: Code,
    until: Instant,
}

pub struct Flow {
    network: Network,
    client: Arc<Client>,
    host: Arc<dyn Host>,
    timing: Timing,
    on_air: OnAir,
    shared: Arc<Mutex<Shared>>,
    statuses: Sender<Status>,
    events: Sender<Event>,
    approved: Sender<Approval>,
    sent: Option<Status>,
    state: State,
    chosen: Option<Chosen>,
    passkey: Option<Passkey>,
    codes: u8,
    /// The number of the running attempt, and its off switch.
    job: (u32, Arc<AtomicBool>),
    /// Restarts when an attempt ends, so its outcome can still be read.
    started: Instant,
    looked: Option<Instant>,
    done: Option<Instant>,
}

impl Flow {
    pub fn new(config: Config, events: Sender<Event>, statuses: Sender<Status>, approved: Sender<Approval>) -> Result<Self, Fault> {
        let shared = Arc::<Mutex<Shared>>::default();
        let state = State { v: protocol::VERSION, check: check_number().ok_or(Fault::Unavailable)?, ..State::default() };
        let state = State { host: config.host.own().is_some(), ..state };
        let on_air = OnAir::start(config.bus, &config.product, shared.clone(), events.clone()).map_err(|_| Fault::Unavailable)?;
        let mut flow = Self {
            network: config.network,
            client: config.client,
            host: config.host,
            timing: config.timing,
            on_air,
            shared,
            statuses,
            events,
            approved,
            sent: None,
            state,
            chosen: None,
            passkey: None,
            codes: 0,
            job: Default::default(),
            started: Instant::now(),
            looked: None,
            done: None,
        };
        let _ = flow.network.scan();
        flow.look();
        flow.publish();
        Ok(flow)
    }

    pub fn run(mut self, events: Receiver<Event>) {
        let fault = loop {
            match events.recv_timeout(self.timing.tick) {
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => break None,
                Ok(Event::Write(value)) => self.command(&value),
                Ok(Event::Read(device)) => {
                    if self.passkey.as_ref().is_some_and(|p| p.device == device) {
                        self.passkey = None;
                    }
                }
                Ok(Event::Pairing(device, passkey)) => self.pairing(device, passkey),
                Ok(Event::PairingCancelled) => self.passkey = None,
                Ok(Event::Job(number, progress)) => {
                    if number == self.job.0 {
                        self.progress(progress);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.done.is_some_and(|at| at.elapsed() >= self.timing.linger) {
                break None;
            }
            if self.done.is_none()
                && self.state.step == Stage::Ready
                && !self.phone_present()
                && self.started.elapsed() >= self.timing.service
            {
                break Some(Fault::TimedOut);
            }
            if self.looked.is_none_or(|at| at.elapsed() >= Duration::from_secs(2)) {
                self.look();
            }
            self.publish();
        };
        self.cancel();
        let mut status = self.status();
        status.step = Step::Stopped;
        status.error = fault;
        let statuses = self.statuses.clone();
        // Off the air before the interface hears of it.
        drop(self);
        let _ = statuses.send(status);
    }

    fn phone_present(&self) -> bool {
        lock(&self.shared).read_at.is_some_and(|at| at.elapsed() < self.timing.phone_lost)
    }

    fn status(&self) -> Status {
        let present = self.phone_present();
        let step = match (&self.state.step, &self.passkey) {
            (Stage::Done, _) => Step::Done,
            // A phone pairing needs its code whatever the box is at.
            (_, Some(p)) => Step::PairingCode(p.code.clone(), p.until),
            (Stage::Ready, None) if present => Step::Connected,
            (Stage::Ready, None) => Step::Waiting,
            (Stage::Joining, None) => Step::Joining,
            (Stage::Downloading | Stage::Starting | Stage::Checking, None) => Step::Checking,
            (Stage::Approve, None) => Step::Approval(Code(self.state.code.clone().unwrap_or_default())),
        };
        let read = lock(&self.shared).read_at.is_some();
        let lost = (read && !present && self.done.is_none()).then_some(Fault::PhoneLost);
        let refusing = (self.codes > CODES && !present).then_some(Fault::TooManyCodes);
        Status {
            step,
            error: self.state.error.or(refusing).or(lost),
            name: self.on_air.name.clone(),
            check: Code(self.state.check.clone()),
            chosen: self.chosen.clone(),
            ethernet: self.state.ethernet,
            wifi: self.state.wifi.clone(),
            progress: progress(self.state.step, self.state.error),
        }
    }

    fn publish(&mut self) {
        if self.passkey.as_ref().is_some_and(|p| Instant::now() >= p.until) {
            self.passkey = None;
        }
        lock(&self.shared).value = self.state.encode();
        let status = self.status();
        if self.sent.as_ref() != Some(&status) {
            self.sent = Some(status.clone());
            let _ = self.statuses.send(status);
        }
    }

    /// Past the limit new phones are refused; one already bonded carries on.
    fn pairing(&mut self, device: String, passkey: u32) {
        self.codes = self.codes.saturating_add(1);
        if self.codes > CODES {
            self.on_air.refuse_pairing();
            self.passkey = None;
            return;
        }
        let code = Code(format!("{passkey:06}"));
        self.passkey = Some(Passkey { device, code, until: Instant::now() + self.timing.pairing });
    }

    /// Refreshes what the phone is told about the network.
    fn look(&mut self) {
        self.looked = Some(Instant::now());
        if let Ok(state) = self.network.state() {
            self.state.ethernet = state.ethernet.is_some_and(|e| e.connected);
            self.state.wifi = state.wifi.and_then(|w| w.connected).map(|c| String::from_utf8_lossy(&c.ssid).into_owned());
        }
        if let Ok(nearby) = self.network.nearby() {
            self.state.nets = nearby
                .into_iter()
                .filter(|n| !n.away && n.security != Security::Unsupported)
                .filter_map(|n| Some(Net { ssid: String::from_utf8(n.ssid).ok()?, signal: n.signal, secure: n.security != Security::Open }))
                .collect();
        }
    }

    fn stage(&mut self, stage: Stage) {
        self.state.step = stage;
        self.publish();
    }

    fn cancel(&self) {
        self.job.1.store(true, Ordering::SeqCst);
    }

    /// What only the running attempt had to say.
    fn forget(&mut self) {
        (self.state.code, self.state.pct, self.state.url, self.state.setup) = (None, None, None, None);
    }

    fn fail(&mut self, fault: Fault) {
        self.cancel();
        self.started = Instant::now();
        self.forget();
        self.state.error = Some(fault);
        self.state.step = Stage::Ready;
        // The phone reads the outcome with the network as it now is.
        self.look();
    }

    fn command(&mut self, value: &[u8]) {
        let Some(request) = protocol::parse(value) else { return };
        // Sent again because its answer was lost, or while the last one is still being tried.
        let trying = matches!(self.state.step, Stage::Joining | Stage::Downloading | Stage::Starting | Stage::Checking);
        if request.id == self.state.id || trying || self.done.is_some() {
            return;
        }
        self.state.id = request.id;
        self.state.error = None;
        match request.command {
            None => self.fail(Fault::Version),
            Some(Command::Scan) => {
                let _ = self.network.scan();
                self.look();
            }
            Some(Command::Setup { server, host, lang, name, wifi }) => {
                self.cancel();
                self.job = (self.job.0 + 1, Arc::default());
                self.forget();
                self.chosen = Some(Chosen { lang, name: name.clone() });
                self.stage(if wifi.is_some() { Stage::Joining } else { Stage::Checking });
                let job = Job {
                    network: self.network.clone(),
                    client: self.client.clone(),
                    events: self.events.clone(),
                    approved: self.approved.clone(),
                    host: self.host.clone(),
                    server_retry: self.timing.server_retry,
                    host_start: self.timing.host_start,
                    code_poll: self.timing.code_poll,
                    number: self.job.0,
                    cancelled: self.job.1.clone(),
                };
                job.start((!host).then_some(server), name, wifi);
            }
        }
    }

    fn progress(&mut self, progress: job::Progress) {
        match progress {
            job::Progress::Joined => {
                self.look();
                self.stage(Stage::Checking);
            }
            job::Progress::Downloading(percent) => {
                self.state.pct = Some(percent);
                self.stage(Stage::Downloading);
            }
            job::Progress::Starting => {
                self.state.pct = None;
                self.stage(Stage::Starting);
            }
            job::Progress::Hosting(url, setup) => (self.state.url, self.state.setup) = (Some(url), setup),
            job::Progress::Code(code) => {
                self.state.code = Some(code);
                self.look();
                self.stage(Stage::Approve);
            }
            job::Progress::Over(Ok(())) => {
                self.forget();
                self.done = Some(Instant::now());
                self.passkey = None;
                self.look();
                self.state.step = Stage::Done;
            }
            job::Progress::Over(Err(fault)) => self.fail(fault),
        }
    }
}

/// Wi-Fi, server, account.
fn progress(stage: Stage, error: Option<Fault>) -> [Progress; 3] {
    use Progress::{Done, Failed, Running, Waiting};
    match (stage, error) {
        (Stage::Joining, _) => [Running, Waiting, Waiting],
        (Stage::Downloading | Stage::Starting | Stage::Checking, _) => [Done, Running, Waiting],
        (Stage::Approve, _) => [Done, Done, Running],
        (Stage::Done, _) => [Done, Done, Done],
        (Stage::Ready, Some(f @ (Fault::WrongPassword | Fault::NetworkNotFound | Fault::NoAddress | Fault::JoinFailed))) => {
            [Failed(f), Waiting, Waiting]
        }
        (Stage::Ready, Some(f @ (Fault::ServerUnreachable | Fault::NoSpace | Fault::DownloadFailed | Fault::StartFailed))) => {
            [Done, Failed(f), Waiting]
        }
        (Stage::Ready, Some(f @ Fault::CodeExpired)) => [Done, Done, Failed(f)],
        (Stage::Ready, _) => [Waiting, Waiting, Waiting],
    }
}

fn check_number() -> Option<String> {
    let mut bytes = [0; 4];
    File::open("/dev/urandom").ok()?.read_exact(&mut bytes).ok()?;
    Some(format!("{:04}", u32::from_le_bytes(bytes) % 10_000))
}
