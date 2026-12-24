//! One attempt, off the thread that answers the phone: join, reach the server, wait for the approval.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use fliks_core::api::{self, Approval, Client, PairingStatus};
use fliks_system::network::{self, Network, Security};

use crate::flow::Event;
use crate::protocol::{Fault, Join};

pub enum Progress {
    Joined,
    /// The code the phone is to approve.
    Code(String),
    Over(Result<(), Fault>),
}

pub struct Job {
    pub network: Network,
    pub client: Arc<Client>,
    pub events: Sender<Event>,
    /// The interface stores the sign-in.
    pub approved: Sender<Approval>,
    pub server_retry: Duration,
    pub code_poll: Duration,
    /// Tells the events of this attempt from those of one it replaced.
    pub number: u32,
    /// Set when the attempt is replaced or the box leaves the air: nothing is changed after that.
    pub cancelled: Arc<AtomicBool>,
}

impl Job {
    pub fn start(self, server: String, name: String, wifi: Option<Join>) {
        thread::spawn(move || {
            if let Some(result) = self.run(&server, &name, wifi.as_ref()).transpose() {
                self.say(Progress::Over(result));
            }
        });
    }

    fn say(&self, progress: Progress) {
        let _ = self.events.send(Event::Job(self.number, progress));
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// `None` when cancelled.
    fn run(&self, server: &str, name: &str, wifi: Option<&Join>) -> Result<Option<()>, Fault> {
        if let Some(wifi) = wifi {
            self.join(wifi)?;
            self.say(Progress::Joined);
        }
        let Some(server) = self.find(server)? else { return Ok(None) };
        let pairing = self.client.pairing_request_on(&server, name).map_err(|e| match e {
            api::Error::Offline(_) => Fault::ServerUnreachable,
            _ => Fault::CodeExpired,
        })?;
        let expires = Instant::now() + Duration::from_secs(pairing.expires_in);
        self.say(Progress::Code(pairing.code));
        loop {
            thread::sleep(self.code_poll);
            if self.cancelled() {
                return Ok(None);
            }
            match self.client.pairing_status_on(&server, &pairing.pairing_id) {
                // Dropped when cancelled, which signs it out.
                Ok(PairingStatus::Approved(_)) if self.cancelled() => return Ok(None),
                Ok(PairingStatus::Approved(approval)) => {
                    return self.approved.send(approval).map(Some).map_err(|_| Fault::CodeExpired);
                }
                Ok(PairingStatus::Over) => return Err(Fault::CodeExpired),
                _ if Instant::now() >= expires => return Err(Fault::CodeExpired),
                // Pending, or no answer for now.
                _ => {}
            }
        }
    }

    fn join(&self, wifi: &Join) -> Result<(), Fault> {
        let ssid = wifi.ssid.as_bytes();
        let password = wifi.password.as_deref().filter(|p| !p.is_empty());
        let seen = self.network.nearby().ok().and_then(|list| list.into_iter().find(|n| n.ssid == ssid));
        // ponytail: a hidden WPA3-only network is taken for WPA2; ask for the security if it ever matters.
        let security = seen.map_or(if password.is_some() { Security::Wpa2 } else { Security::Open }, |n| n.security);
        self.network.join(ssid, security, password, wifi.hidden).map_err(|e| match e {
            network::Error::WrongPassword => Fault::WrongPassword,
            network::Error::NotFound => Fault::NetworkNotFound,
            network::Error::NoAddress => Fault::NoAddress,
            _ => Fault::JoinFailed,
        })
    }

    /// A link just up may not resolve names yet.
    fn find(&self, server: &str) -> Result<Option<String>, Fault> {
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(self.server_retry);
            }
            if self.cancelled() {
                return Ok(None);
            }
            match self.client.find(server) {
                Ok(found) => return Ok((!self.cancelled()).then_some(found)),
                Err(api::Error::Offline(_)) => {}
                Err(_) => break,
            }
        }
        Err(Fault::ServerUnreachable)
    }
}
