//! The box's network, Bluetooth and buttons: the real ones on a device, a fake anywhere else.

mod abilities;
mod fake;
mod real;

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, RwLock};

pub use abilities::Abilities;
#[cfg(test)]
pub use fake::Fake;
use fliks_core::api::Client;
use fliks_setup::{Fault, Setup, Status};
use fliks_system::audio;
use fliks_system::bluetooth::{self as bt, Step};
use fliks_system::cec;
use fliks_system::device;
use fliks_system::fan::Fan;
use fliks_system::health::Current;
use fliks_system::hosting::{Disk, Folder, Machine, NewShare, Own, Problem, Share};
use fliks_system::input;
use fliks_system::network::{self as net, Address, Link, Nearby, Security};
use fliks_system::remotes::{DeviceId, UserMaps};
use fliks_system::storage::Storage;
use fliks_system::tvs::{self, HomeButton, Offer, Relay, Tv, TvApp};
use fliks_system::updates::Updates;

pub trait System: Send + Sync {
    fn network(&self) -> Result<net::State, net::Error>;
    fn nearby(&self) -> Result<Vec<Nearby>, net::Error>;
    fn scan(&self);
    fn join(&self, ssid: &[u8], security: Security, password: Option<&str>, hidden: bool) -> Result<(), net::Error>;
    fn cancel_join(&self);
    /// Keeps a network for later, without trying it.
    fn save_network(&self, ssid: &[u8], password: Option<&str>) -> Result<(), net::Error>;
    fn forget_network(&self, ssid: &[u8]) -> Result<(), net::Error>;
    fn set_address(&self, link: Link, address: &Address) -> Result<(), net::Error>;
    fn is_fixed(&self, link: Link) -> bool;

    fn bluetooth(&self) -> Result<bt::State, bt::Error>;
    /// Starts a search that ends by itself, or stops it.
    fn search(&self, on: bool) -> Result<(), bt::Error>;
    fn setup(&self, address: &str, steps: &Sender<Step>) -> Result<(), bt::Error>;
    fn cancel_setup(&self, address: &str);
    fn rename(&self, address: &str, name: &str) -> Result<(), bt::Error>;
    fn forget_device(&self, address: &str, controls: &[&str]) -> Result<(), bt::Error>;

    /// What this device is called before anyone names it.
    fn product(&self) -> &str;
    /// The name it has until someone gives one.
    fn default_name(&self) -> String {
        self.product().into()
    }
    /// What plays and what fits here.
    fn abilities(&self) -> Abilities;

    /// Where the sound can go. `hdmi` is the port the screen is on, from 1.
    fn outputs(&self, hdmi: Option<u32>) -> Vec<audio::Output>;
    /// Told when outputs may have changed; `None` where nothing tells.
    fn output_changes(&self) -> Option<audio::Changes> {
        None
    }

    /// Whether a phone can set the box up.
    fn phone_offered(&self) -> bool {
        false
    }
    /// Puts the box on the air for a phone. Waits on Bluetooth.
    fn phone_setup(&self, _client: Arc<Client>) -> Result<(Setup, Receiver<Status>), Fault> {
        Err(Fault::Unavailable)
    }

    /// The HDMI-CEC bus to the TV.
    fn cec(&self) -> Arc<dyn cec::Adapter>;
    /// Without it, nothing can be asked of the TV.
    fn has_cec(&self) -> bool {
        true
    }
    /// The TVs on the network whose apps or channels the box can open. Takes a few seconds.
    fn find_tvs(&self, _offer: Offer) -> Vec<Tv> {
        Vec::new()
    }
    /// Waits until someone accepts it on the TV, a minute at most and while `wanted`. The others wait on the network.
    fn pair_tv(&self, _tv: &Tv, _offer: Offer, _wanted: &dyn Fn() -> bool) -> tvs::Result<(Tv, Vec<TvApp>)> {
        Err(tvs::Problem::Unreachable)
    }
    fn tv_apps(&self, _tv: &Tv, _offer: Offer) -> tvs::Result<(Tv, Vec<TvApp>)> {
        Err(tvs::Problem::Unreachable)
    }
    fn tv_icon(&self, _tv: &Tv, _app: &TvApp) -> Option<Vec<u8>> {
        None
    }
    /// None for a TV that does not tell.
    fn tv_home_button(&self, _tv: &Tv, _pressed: Box<dyn Fn() + Send>) -> Option<HomeButton> {
        None
    }
    fn open_tv_app(&self, _tv: &Tv, _app: &str, _ended: Box<dyn FnOnce() + Send>) -> tvs::Result<Relay> {
        Err(tvs::Problem::Unreachable)
    }
    /// Restarts the box; false when it could not be asked.
    fn restart(&self) -> bool;
    /// The box was just powered on, or restarted on request.
    fn powered_on(&self) -> bool {
        false
    }
    fn storage(&self) -> Storage;
    fn fan(&self) -> Fan {
        Fan::default()
    }
    fn updates(&self) -> Updates;
    /// The box's own server; `None` where there can be none. Waits on the bus.
    fn own_server(&self) -> Option<Own> {
        None
    }
    /// A server's folder is on the box: a reset erases it, whatever is left in it.
    fn holds_server(&self) -> bool {
        false
    }
    /// Turns it on or off; false when that failed.
    fn host(&self, _on: bool) -> bool {
        false
    }
    /// With its library. Waits until it has stopped; false when that failed.
    fn delete_server(&self) -> bool {
        false
    }
    fn server_updates(&self) -> Updates {
        Updates::server()
    }
    /// The power supply and the USB disks, now.
    fn current(&self) -> Current {
        Current::default()
    }
    /// What that server can read. These wait on the bus, some on a disk or the network.
    fn disks(&self) -> Vec<Disk> {
        Vec::new()
    }
    fn shares(&self) -> Vec<Share> {
        Vec::new()
    }
    fn eject(&self, _disk: &str) -> Result<(), Problem> {
        Err(Problem::Failed)
    }
    fn set_writable(&self, _disk: &str, _on: bool) -> Result<(), Problem> {
        Err(Problem::Failed)
    }
    fn machines(&self) -> Vec<Machine> {
        Vec::new()
    }
    fn folders(&self, _address: &str, _user: &str, _password: &str) -> Result<Vec<Folder>, Problem> {
        Err(Problem::Failed)
    }
    fn add_share(&self, _share: &NewShare) -> Result<(), Problem> {
        Err(Problem::Failed)
    }
    fn accept_share(&self, _name: &str) -> Result<(), Problem> {
        Err(Problem::Failed)
    }
    fn remove_share(&self, _name: &str) -> Result<(), Problem> {
        Err(Problem::Failed)
    }
    fn set_time_zone(&self, zone: &str);
    /// The log lines a problem report shows.
    fn log(&self) -> Vec<String>;

    fn inputs(&self) -> Vec<input::Device>;
    /// Button events, and whether navigation comes from them: on a PC the window's keys already do it.
    fn input(&self, maps: Arc<RwLock<UserMaps>>) -> (Receiver<input::Event>, bool);
    /// Fake only, for the dev script.
    #[cfg(feature = "dev")]
    fn command(&self, _command: &str, _arg: &str) {}
}

/// Button events read from the input devices, and whether that worked.
fn watch_input(maps: Arc<RwLock<UserMaps>>) -> (Receiver<input::Event>, bool) {
    match input::watch(maps) {
        Ok(events) => (events, true),
        Err(e) => {
            eprintln!("remote buttons cannot be read: {e:?}");
            (std::sync::mpsc::channel().1, false)
        }
    }
}

/// The one place that decides: only a device may touch the real radios.
/// `boxed` has no window, so even the fake then reads the real input devices.
pub fn open(boxed: bool) -> Arc<dyn System> {
    if let Some(product) = device::product() {
        Arc::new(real::Real::new(product))
    } else {
        let scenario = std::env::var("FLIKS_TV_FAKE").unwrap_or_default();
        let mut fake = fake::Fake::new(&scenario, std::time::Duration::from_millis(1500));
        fake.real_input = boxed;
        Arc::new(fake)
    }
}

/// Notes a device that sent a button; true the first time. A headset may share its id with the TV's silent remote.
pub fn hear(heard: &mut Vec<DeviceId>, device: DeviceId, headset: bool) -> bool {
    let new = !headset && !heard.contains(&device);
    if new {
        heard.push(device);
    }
    new
}

/// The ways to control the box that work now: Bluetooth addresses, or the name of any other device.
pub fn controls(devices: &[bt::Device], inputs: &[input::Device], heard: &[DeviceId]) -> Vec<String> {
    let mut all: Vec<String> = devices.iter().filter(|d| d.ready && d.kind.is_control()).map(|d| d.address.clone()).collect();
    for input in inputs {
        let bluetooth = devices.iter().any(|d| d.address.eq_ignore_ascii_case(&input.address));
        // HDMI-CEC is always listed: it counts once it has sent a button.
        if !bluetooth && input.navigates && (!input.cec || heard.contains(&input.id)) {
            all.push(input.name.clone());
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headset_press_does_not_speak_for_the_tv_remote() {
        let id = DeviceId { vendor: 0, product: 0 };
        let tv = input::Device {
            node: "/dev/input/event0".into(),
            name: "TV".into(),
            id,
            address: String::new(),
            cec: true,
            navigates: true,
            headset: false,
            gamepad: false,
        };
        let mut heard = Vec::new();
        assert!(!hear(&mut heard, id, true));
        assert!(controls(&[], std::slice::from_ref(&tv), &heard).is_empty());
        assert!(hear(&mut heard, id, false) && !hear(&mut heard, id, false));
        assert_eq!(controls(&[], &[tv], &heard), ["TV"]);
    }

    #[test]
    fn a_silent_tv_remote_is_not_a_way_to_control() {
        let id = DeviceId { vendor: 0, product: 0 };
        let cec = input::Device {
            node: "event0".into(),
            name: "vc4".into(),
            id,
            address: String::new(),
            cec: true,
            navigates: true,
            headset: false,
            gamepad: false,
        };
        assert!(controls(&[], std::slice::from_ref(&cec), &[]).is_empty());
        assert_eq!(controls(&[], &[cec], &[id]), ["vc4"]);
    }

    #[test]
    fn media_keys_alone_are_not_a_way_to_control() {
        let id = DeviceId { vendor: 0, product: 0 };
        let headset = input::Device {
            node: "event1".into(),
            name: "AVRCP".into(),
            id,
            address: String::new(),
            cec: false,
            navigates: false,
            headset: true,
            gamepad: false,
        };
        assert!(controls(&[], &[headset], &[]).is_empty());
    }
}
