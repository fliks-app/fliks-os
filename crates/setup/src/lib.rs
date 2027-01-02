//! Setup of a new box from the Fliks phone app over Bluetooth LE, see `PROTOCOL.md`.
//! The interface draws each [`Status`]; dropping [`Setup`] takes the box off the air.

#[cfg(target_os = "linux")]
mod flow;
#[cfg(target_os = "linux")]
mod gatt;
#[cfg(target_os = "linux")]
mod job;
pub mod protocol;

use std::fmt;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use fliks_core::api::Approval;
#[cfg(target_os = "linux")]
use {
    fliks_core::api::Client,
    fliks_system::device,
    fliks_system::hosting::{self, Host},
    fliks_system::network::Network,
    std::sync::Arc,
    std::sync::mpsc::{Sender, channel},
    std::thread::{self, JoinHandle},
    zbus::blocking::{Connection, connection::Builder},
};

pub use protocol::Fault;

/// A code to show on screen, kept out of `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct Code(pub String);

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// "Open Fliks on your phone."
    Waiting,
    /// To type on the phone, until that instant.
    PairingCode(Code, Instant),
    /// The phone is filling the form.
    Connected,
    Joining,
    Checking,
    /// The phone is signing the box in.
    Approval(Code),
    Done,
    /// Off the air; `Status::error` says why, if it was not asked for.
    Stopped,
}

/// One of the three steps the TV lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Waiting,
    Running,
    Done,
    Failed(Fault),
}

/// What the phone chose, for the interface to apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    pub lang: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub step: Step,
    pub error: Option<Fault>,
    /// The name the phone lists.
    pub name: String,
    /// As last sent by the phone: apply it only at `Step::Done`.
    pub chosen: Option<Chosen>,
    pub ethernet: bool,
    /// The network joined.
    pub wifi: Option<String>,
    /// Wi-Fi, server, account.
    pub progress: [Progress; 3],
}

impl Status {
    /// "Continue with the remote" stays open until the account step starts.
    pub fn remote_allowed(&self) -> bool {
        matches!(self.progress[2], Progress::Waiting | Progress::Failed(_))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// How long the box stays on the air.
    pub service: Duration,
    /// Still on the air after success, for the phone to read it.
    pub linger: Duration,
    pub phone_lost: Duration,
    /// How long a pairing code is good for: the Bluetooth stack's own limit.
    pub pairing: Duration,
    pub code_poll: Duration,
    pub server_retry: Duration,
    /// How long the box's own server may take to start: the first time creates its database.
    pub host_start: Duration,
    pub tick: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        let secs = Duration::from_secs;
        Self {
            service: secs(15 * 60),
            linger: secs(30),
            phone_lost: secs(15),
            pairing: secs(30),
            code_poll: secs(2),
            server_retry: secs(2),
            host_start: secs(20 * 60),
            tick: Duration::from_millis(500),
        }
    }
}

#[cfg(target_os = "linux")]
pub struct Config {
    /// Starts the name on the air.
    pub product: String,
    /// Carries BlueZ; its own connection, one per `Setup`.
    pub bus: Connection,
    pub network: Network,
    pub client: Arc<Client>,
    pub host: Arc<dyn Host>,
    pub timing: Timing,
}

#[cfg(target_os = "linux")]
impl Config {
    /// The box's own services.
    pub fn system(client: Arc<Client>) -> Result<Self, Fault> {
        let bus = Builder::system().and_then(|b| b.method_timeout(Duration::from_secs(30)).build());
        Ok(Self {
            product: device::product().ok_or(Fault::Unavailable)?,
            bus: bus.map_err(|_| Fault::Unavailable)?,
            network: Network::system().map_err(|_| Fault::Unavailable)?,
            client,
            host: Arc::new(hosting::System),
            timing: Timing::default(),
        })
    }
}

#[cfg(target_os = "linux")]
pub struct Setup {
    events: Sender<flow::Event>,
    flow: Option<JoinHandle<()>>,
    approved: Option<Receiver<Approval>>,
}

#[cfg(target_os = "linux")]
impl Setup {
    /// Puts the box on the air. The first status is already in the receiver's queue.
    pub fn start(config: Config) -> Result<(Self, Receiver<Status>), Fault> {
        let (events, inbox) = channel();
        let (statuses, outbox) = channel();
        let (approvals, approved) = channel();
        let flow = flow::Flow::new(config, events.clone(), statuses, approvals)?;
        let flow = Some(thread::spawn(move || flow.run(inbox)));
        Ok((Self { events, flow, approved: Some(approved) }, outbox))
    }

    /// Where the sign-in the phone approved arrives, before `Step::Done`: give it to `Client::sign_in`.
    pub fn approvals(&mut self) -> Option<Receiver<Approval>> {
        self.approved.take()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Setup {
    /// Off the air, and the running attempt cancelled, by the time this returns.
    fn drop(&mut self) {
        let _ = self.events.send(flow::Event::Stop);
        if let Some(flow) = self.flow.take() {
            let _ = flow.join();
        }
    }
}

/// Only a Linux box is set up this way: none is ever made elsewhere.
#[cfg(not(target_os = "linux"))]
pub enum Setup {}

#[cfg(not(target_os = "linux"))]
impl Setup {
    pub fn approvals(&mut self) -> Option<Receiver<Approval>> {
        match *self {}
    }
}
