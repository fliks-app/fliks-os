use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use fliks_core::api::Client;
use fliks_setup::{Config, Fault, Setup, Status};
use fliks_system::audio;
use fliks_system::bluetooth::{self as bt, Bluetooth, Step};
use fliks_system::input;
use fliks_system::network::{self as net, Address, Link, Nearby, Network, Security};
use fliks_system::power;
use fliks_system::remotes::UserMaps;
use fliks_system::storage::Storage;
use fliks_system::tvs::{self, HomeButton, Offer, Relay, Tv, TvApp};
use fliks_system::updates::Updates;
use fliks_system::{cec, clock, device, health, hosting};

use super::{Abilities, System};

pub struct Real {
    product: String,
    network: Option<Network>,
    bluetooth: Option<Bluetooth>,
    bus: Option<audio::Connection>,
}

impl Real {
    pub fn new(product: String) -> Self {
        let network = Network::system().ok();
        Self { product, network, bluetooth: Bluetooth::system().ok(), bus: audio::bus() }
    }

    fn net(&self) -> Result<&Network, net::Error> {
        self.network.as_ref().ok_or(net::Error::Unavailable)
    }

    fn bt(&self) -> Result<&Bluetooth, bt::Error> {
        self.bluetooth.as_ref().ok_or(bt::Error::Unavailable)
    }
}

impl System for Real {
    fn product(&self) -> &str {
        &self.product
    }

    fn abilities(&self) -> Abilities {
        Abilities::of_box()
    }

    fn outputs(&self, hdmi: Option<u32>) -> Vec<audio::Output> {
        audio::list(hdmi, self.bus.as_ref())
    }

    fn output_changes(&self) -> Option<audio::Changes> {
        self.bus.as_ref().and_then(audio::changes)
    }

    fn network(&self) -> Result<net::State, net::Error> {
        self.net()?.state()
    }

    fn nearby(&self) -> Result<Vec<Nearby>, net::Error> {
        self.net()?.nearby()
    }

    fn scan(&self) {
        // Refused while a scan is already running.
        let _ = self.net().and_then(Network::scan);
    }

    fn join(&self, ssid: &[u8], security: Security, password: Option<&str>, hidden: bool) -> Result<(), net::Error> {
        self.net()?.join(ssid, security, password, hidden)
    }

    fn save_network(&self, ssid: &[u8], password: Option<&str>) -> Result<(), net::Error> {
        self.net()?.add(ssid, password)
    }

    fn cancel_join(&self) {
        if let Ok(network) = self.net() {
            network.cancel();
        }
    }

    fn forget_network(&self, ssid: &[u8]) -> Result<(), net::Error> {
        self.net()?.forget(ssid)
    }

    fn set_address(&self, link: Link, address: &Address) -> Result<(), net::Error> {
        self.net()?.set_address(link, address)
    }

    fn is_fixed(&self, link: Link) -> bool {
        self.net().and_then(|n| n.is_fixed(link)).unwrap_or(false)
    }

    fn bluetooth(&self) -> Result<bt::State, bt::Error> {
        self.bt()?.state()
    }

    fn search(&self, on: bool) -> Result<(), bt::Error> {
        let bluetooth = self.bt()?;
        if !on {
            return bluetooth.stop_discovery();
        }
        bluetooth.set_powered(true, &[])?;
        bluetooth.start_discovery(Duration::from_secs(60))
    }

    fn setup(&self, address: &str, steps: &Sender<Step>) -> Result<(), bt::Error> {
        self.bt()?.setup(address, steps)
    }

    fn cancel_setup(&self, address: &str) {
        let _ = self.bt().and_then(|b| b.cancel_setup(address));
    }

    fn rename(&self, address: &str, name: &str) -> Result<(), bt::Error> {
        self.bt()?.rename(address, name)
    }

    fn forget_device(&self, address: &str, controls: &[&str]) -> Result<(), bt::Error> {
        self.bt()?.forget(address, controls)
    }

    fn phone_offered(&self) -> bool {
        self.bt().and_then(|b| b.state()).is_ok_and(|s| s.powered.is_some())
    }

    fn phone_setup(&self, client: Arc<Client>) -> Result<(Setup, Receiver<Status>), Fault> {
        self.bt().and_then(|b| b.set_powered(true, &[])).map_err(|_| Fault::Unavailable)?;
        Setup::start(Config::system(client)?)
    }

    fn default_name(&self) -> String {
        device::default_name().unwrap_or_else(|| self.product.clone())
    }

    fn storage(&self) -> Storage {
        Storage::default()
    }

    fn updates(&self) -> Updates {
        Updates::default()
    }

    fn own_server(&self) -> Option<hosting::Own> {
        hosting::state().inspect_err(|e| eprintln!("own server: {}", fliks_system::bus::error_name(e))).ok()
    }

    fn holds_server(&self) -> bool {
        holds(Path::new("/data/server"))
    }

    fn host(&self, on: bool) -> bool {
        hosting::turn(on).inspect_err(|e| eprintln!("own server not set: {}", fliks_system::bus::error_name(e))).is_ok()
    }

    fn delete_server(&self) -> bool {
        hosting::delete().inspect_err(|e| eprintln!("own server not deleted: {}", fliks_system::bus::error_name(e))).is_ok()
    }

    fn disks(&self) -> Vec<hosting::Disk> {
        hosting::disks()
    }

    fn shares(&self) -> Vec<hosting::Share> {
        hosting::shares()
    }

    fn eject(&self, disk: &str) -> Result<(), hosting::Problem> {
        hosting::eject(disk)
    }

    fn set_writable(&self, disk: &str, on: bool) -> Result<(), hosting::Problem> {
        hosting::set_writable(disk, on)
    }

    fn machines(&self) -> Vec<hosting::Machine> {
        hosting::machines()
    }

    fn folders(&self, address: &str, user: &str, password: &str) -> Result<Vec<hosting::Folder>, hosting::Problem> {
        hosting::folders(address, user, password)
    }

    fn add_share(&self, share: &hosting::NewShare) -> Result<(), hosting::Problem> {
        hosting::add_share(share)
    }

    fn accept_share(&self, name: &str) -> Result<(), hosting::Problem> {
        hosting::accept_share(name)
    }

    fn remove_share(&self, name: &str) -> Result<(), hosting::Problem> {
        hosting::remove_share(name)
    }

    fn set_time_zone(&self, zone: &str) {
        let run = std::env::var_os("RUNTIME_DIRECTORY").map_or_else(|| "/run/fliks".into(), std::path::PathBuf::from);
        if let Err(e) = clock::set(&run, zone) {
            eprintln!("time zone not set: {e}");
        }
    }

    fn current(&self) -> health::Current {
        health::current()
    }

    fn log(&self) -> Vec<String> {
        health::log()
    }

    fn cec(&self) -> Arc<dyn cec::Adapter> {
        Arc::new(cec::Device::default())
    }

    fn has_cec(&self) -> bool {
        cec::present()
    }

    fn find_tvs(&self, offer: Offer) -> Vec<Tv> {
        tvs::find(offer)
    }

    fn pair_tv(&self, tv: &Tv, offer: Offer, wanted: &dyn Fn() -> bool) -> tvs::Result<(Tv, Vec<TvApp>)> {
        tvs::pair(tv, offer, wanted)
    }

    fn tv_apps(&self, tv: &Tv, offer: Offer) -> tvs::Result<(Tv, Vec<TvApp>)> {
        tvs::apps(tv, offer)
    }

    fn tv_icon(&self, tv: &Tv, app: &TvApp) -> Option<Vec<u8>> {
        tvs::icon(tv, app)
    }

    fn tv_home_button(&self, tv: &Tv, pressed: Box<dyn Fn() + Send>) -> Option<HomeButton> {
        tvs::home_button(tv, pressed)
    }

    fn open_tv_app(&self, tv: &Tv, app: &str, ended: Box<dyn FnOnce() + Send>) -> tvs::Result<Relay> {
        tvs::open(tv, app, ended)
    }

    fn powered_on(&self) -> bool {
        let run = std::env::var_os("RUNTIME_DIRECTORY").map_or_else(|| "/run/fliks".into(), std::path::PathBuf::from);
        power::powered_on(&run, std::path::Path::new("/data/update/state"))
    }

    fn restart(&self) -> bool {
        power::restart().inspect_err(|e| eprintln!("restart refused: {}", fliks_system::bus::error_name(e))).is_ok()
    }

    fn inputs(&self) -> Vec<input::Device> {
        input::devices()
    }

    fn input(&self, maps: Arc<RwLock<UserMaps>>) -> (Receiver<input::Event>, bool) {
        super::watch_input(maps)
    }
}

/// What cannot be told counts as there: the reset's question must not leave it out.
fn holds(folder: &Path) -> bool {
    folder.try_exists().unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_folder_counts_with_nothing_in_it() {
        let folder = std::env::temp_dir().join(format!("fliks-held-{}", std::process::id()));
        assert!(!holds(&folder));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(holds(&folder));
        std::fs::remove_dir(folder).unwrap();
    }
}
