//! A believable network and a few devices, all invented. Nothing here reaches the system.

use std::fs;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use fliks_system::audio;
use fliks_system::bluetooth::{self as bt, Device, Kind, Step};
use fliks_system::fan::Fan;
use fliks_system::hosting::{Disk, Folder, Machine, NewShare, Own, Problem, Share};
use fliks_system::input;
use fliks_system::network::{self as net, Address, Connected, Ethernet, Ip, Link, Nearby, Security, Wifi};
use fliks_system::remotes::{DeviceId, UserMaps};
use fliks_system::storage::Storage;
use fliks_system::updates::Updates;
use fliks_system::{cec, tvs};

use super::{Abilities, System};

/// What every secured network here expects.
pub const PASSWORD: &str = "lumiere-42";
const REMOTE: &str = "F1:00:00:00:00:01";
const HEADSET: &str = "F1:00:00:00:00:02";
const SPEAKER: &str = "F1:00:00:00:00:05";
const FIRE_TV: DeviceId = DeviceId { vendor: 0x0171, product: 0x043e };

struct World {
    cable: bool,
    wifi: bool,
    bluetooth: bool,
    joined: Option<Vec<u8>>,
    networks: Vec<Nearby>,
    fixed: Option<Address>,
    devices: Vec<Device>,
    search: Option<Instant>,
    input: Option<(Sender<input::Event>, Arc<RwLock<UserMaps>>)>,
    own: Own,
    disks: Vec<Disk>,
    shares: Vec<Share>,
    /// No machine on the network shares anything.
    alone: bool,
}

pub struct Fake {
    world: Mutex<World>,
    delay: Duration,
    stale: bool,
    cancels: AtomicU64,
    /// No window to take keys from: read the input devices.
    pub real_input: bool,
    french_tv: bool,
    phone: bool,
    cec: bool,
    /// Stands for `/data` and `/run`.
    folder: Scratch,
}

/// Each fake's own, gone with it: tests run side by side in one process.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A box with an update on offer; `damaged` for storage that cannot be read.
fn folder(damaged: bool) -> Scratch {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let made = MADE.fetch_add(1, Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("fliks-fake-{}-{made}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    let _ = fs::create_dir_all(&folder);
    let _ = fs::write(folder.join("release"), "VERSION=1.0.0\n");
    let _ = fs::write(folder.join("status"), "state=idle\nversion=1.1.0\n");
    let _ = fs::create_dir_all(folder.join("pins"));
    for pin in 4..=27 {
        let _ = fs::write(folder.join(format!("pins/{pin}.dtbo")), "");
    }
    let _ = fs::write(folder.join("model"), "Raspberry Pi 4 Model B Rev 1.4\0");
    if damaged {
        let _ = fs::write(folder.join("state"), "state=damaged\n");
    }
    Scratch(folder)
}

/// A TV on CEC that turns the volume buttons down, and says once that its menus are in French when asked to.
struct Tv {
    french: AtomicBool,
}

impl cec::Adapter for Tv {
    fn address(&self) -> Option<(u8, u16)> {
        Some((4, 0x1000))
    }

    fn ask(&self, message: &[u8], _reply: u8) -> Option<u8> {
        self.transmit(message).then_some(0)
    }

    fn transmit(&self, message: &[u8]) -> bool {
        eprintln!("fake cec: {message:02x?}");
        message.get(1) != Some(&0x44)
    }

    fn receive(&self) -> Option<Vec<u8>> {
        if self.french.swap(false, Ordering::SeqCst) {
            thread::sleep(Duration::from_secs(1));
            return Some(b"\x0f\x32fre".to_vec());
        }
        thread::sleep(Duration::from_secs(3600));
        None
    }
}

fn network(name: &str, signal: u8, security: Security, known: bool) -> Nearby {
    Nearby { ssid: name.into(), signal, security, known, connected: false, away: false }
}

fn device(address: &str, name: &str, kind: Kind, paired: bool) -> Device {
    Device {
        address: address.into(),
        name: name.into(),
        kind,
        paired,
        connected: false,
        battery: None,
        ready: false,
        seen: false,
        near: false,
    }
}

impl Fake {
    /// `scenario`: any of `cable`, `nowifi`, `nobluetooth`, `nocec`, `offline`, `noremote`, `phone` (offers the choice), `frenchtv`, `stale` (Salon's saved password changed).
    pub fn new(scenario: &str, delay: Duration) -> Self {
        let has = |word| scenario.split(',').any(|w| w.trim() == word);
        let online = !has("offline");
        let mut devices = vec![device(HEADSET, "Casque Atelier", Kind::Headphones, true)];
        if !has("noremote") {
            let remote = device(REMOTE, "Télécommande Fire TV", Kind::Remote, true);
            devices.insert(0, Device { connected: true, ready: true, battery: Some(98), ..remote });
        }
        let world = World {
            cable: has("cable"),
            wifi: !has("nowifi"),
            bluetooth: !has("nobluetooth"),
            joined: (online && !has("nowifi")).then(|| "Maison".into()),
            networks: vec![
                network("Maison", 90, Security::Wpa2, online),
                network("Salon", 78, Security::Wpa2, has("stale")),
                network("Bureau", 64, Security::Wpa3, false),
                network("Invités", 42, Security::Open, false),
                network("Grenier", 30, Security::Wpa2, false),
                network("Ancienne box", 22, Security::Unsupported, false),
            ],
            fixed: None,
            devices,
            search: None,
            input: None,
            own: Own { code: "305871".into(), ..Own::default() },
            disks: vec![
                Disk {
                    name: "Films-6E1F".into(),
                    label: "Films".into(),
                    size: 4_000_000_000_000,
                    free: 812_000_000_000,
                    mounted: true,
                    writable: false,
                    problem: String::new(),
                },
                Disk { name: "Mac-03AA".into(), label: "Mac".into(), problem: "format".into(), ..Disk::default() },
            ],
            shares: Vec::new(),
            alone: false,
        };
        Self {
            world: Mutex::new(world),
            delay,
            stale: has("stale"),
            cancels: AtomicU64::new(0),
            real_input: false,
            french_tv: has("frenchtv"),
            phone: has("phone"),
            cec: !has("nocec"),
            folder: folder(has("damaged")),
        }
    }

    #[cfg(test)]
    pub fn folder(&self) -> &Path {
        &self.folder.0
    }

    fn lock(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the delay of a real operation; false when cancelled meanwhile.
    fn busy(&self) -> bool {
        let cancels = self.cancels.load(Ordering::SeqCst);
        let end = Instant::now() + self.delay;
        while Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
            if self.cancels.load(Ordering::SeqCst) != cancels {
                return false;
            }
        }
        true
    }

    #[cfg(feature = "dev")]
    fn press(&self, code: u16, repeats: usize) {
        let world = self.lock();
        let Some((tx, maps)) = &world.input else { return };
        let key = maps.read().unwrap_or_else(PoisonError::into_inner).key(FIRE_TV, code);
        use input::Action;
        let actions = [Action::Press].into_iter().chain(std::iter::repeat_n(Action::Repeat, repeats)).chain([Action::Release]);
        for action in actions {
            let _ = tx.send(input::Event::Button { device: FIRE_TV, code, key, action, headset: false, cec: false });
        }
    }
}

impl System for Fake {
    fn product(&self) -> &str {
        "Fliks TV"
    }

    fn abilities(&self) -> Abilities {
        Abilities { h264_4k: !self.real_input, ..Default::default() }.overridden()
    }

    fn outputs(&self, _hdmi: Option<u32>) -> Vec<audio::Output> {
        let tv = audio::Output {
            id: "tv".into(),
            kind: audio::Kind::Tv,
            name: String::new(),
            // A PC's own output: nothing here names a card.
            device: "auto".into(),
            passthrough_device: "auto".into(),
            channels: 6,
            formats: vec!["ac3", "eac3", "dts"],
        };
        let headsets = self.lock().devices.iter().filter(|d| d.kind == Kind::Headphones && d.connected).cloned().collect::<Vec<_>>();
        let headsets = headsets.into_iter().map(|d| audio::Output { device: "auto".into(), ..audio::headset(&d.address, d.name) });
        std::iter::once(tv).chain(headsets).collect()
    }

    fn network(&self) -> Result<net::State, net::Error> {
        let world = self.lock();
        let ip = |connected: bool| {
            if !connected {
                return Ip::default();
            }
            match &world.fixed {
                Some(Address::Manual { address, prefix, gateway, dns }) => {
                    Ip { addresses: vec![(*address, *prefix)], gateway: Some(*gateway), dns: dns.clone() }
                }
                _ => Ip {
                    addresses: vec![([192, 0, 2, 24].into(), 24)],
                    gateway: Some([192, 0, 2, 1].into()),
                    dns: vec![[192, 0, 2, 1].into()],
                },
            }
        };
        let ethernet = Ethernet { plugged: world.cable, connected: world.cable, ip: ip(world.cable) };
        let connected = world.joined.as_ref().and_then(|ssid| {
            let ap = world.networks.iter().find(|n| &n.ssid == ssid)?;
            Some(Connected { ssid: ssid.clone(), signal: ap.signal })
        });
        let wifi = Wifi { enabled: true, ip: ip(connected.is_some()), connected };
        let active = if world.cable { Some(Link::Ethernet) } else { wifi.connected.as_ref().map(|_| Link::Wifi) };
        Ok(net::State { ethernet: Some(ethernet), wifi: world.wifi.then_some(wifi), active })
    }

    fn nearby(&self) -> Result<Vec<Nearby>, net::Error> {
        let world = self.lock();
        if !world.wifi {
            return Err(net::Error::Unavailable);
        }
        let mut list = world.networks.clone();
        for n in &mut list {
            n.connected = world.joined.as_ref() == Some(&n.ssid);
        }
        list.sort_by(|a, b| a.away.cmp(&b.away).then(b.signal.cmp(&a.signal)).then_with(|| a.ssid.cmp(&b.ssid)));
        Ok(list)
    }

    fn scan(&self) {}

    fn join(&self, ssid: &[u8], security: Security, password: Option<&str>, hidden: bool) -> Result<(), net::Error> {
        let (found, known) = {
            let world = self.lock();
            let found = world.networks.iter().find(|n| n.ssid == ssid);
            (found.is_some(), found.is_some_and(|n| n.known))
        };
        if security == Security::Unsupported {
            return Err(net::Error::Unsupported);
        }
        if !self.busy() {
            return Err(net::Error::Cancelled);
        }
        // "Cave" is the hidden network of this world.
        if !found && !(hidden && ssid == b"Cave") {
            return Err(net::Error::NotFound);
        }
        let saved = known && password.is_none() && !(self.stale && ssid == b"Salon");
        if security != Security::Open && !saved && password != Some(PASSWORD) {
            return Err(net::Error::WrongPassword);
        }
        if ssid == b"Grenier" {
            return Err(net::Error::NoAddress);
        }
        let mut world = self.lock();
        if !found {
            world.networks.push(network(&String::from_utf8_lossy(ssid), 55, security, true));
        }
        world.networks.iter_mut().filter(|n| n.ssid == ssid).for_each(|n| n.known = true);
        world.joined = Some(ssid.to_vec());
        Ok(())
    }

    fn save_network(&self, ssid: &[u8], password: Option<&str>) -> Result<(), net::Error> {
        if password.is_some_and(|p| p.len() < 8) {
            return Err(net::Error::WrongPassword);
        }
        let mut world = self.lock();
        if world.joined.as_deref() == Some(ssid) {
            return Err(net::Error::InUse);
        }
        if !world.networks.iter().any(|n| n.ssid == ssid) {
            let new = network(&String::from_utf8_lossy(ssid), 0, Security::Wpa2, false);
            world.networks.push(Nearby { away: true, ..new });
        }
        world.networks.iter_mut().filter(|n| n.ssid == ssid).for_each(|n| n.known = true);
        Ok(())
    }

    fn cancel_join(&self) {
        self.cancels.fetch_add(1, Ordering::SeqCst);
    }

    fn forget_network(&self, ssid: &[u8]) -> Result<(), net::Error> {
        let mut world = self.lock();
        world.networks.iter_mut().filter(|n| n.ssid == ssid).for_each(|n| n.known = false);
        // Out of range and no longer saved: nothing is left to list.
        world.networks.retain(|n| n.known || !n.away);
        if world.joined.as_deref() == Some(ssid) {
            world.joined = None;
        }
        Ok(())
    }

    fn set_address(&self, _link: Link, address: &Address) -> Result<(), net::Error> {
        if !self.busy() {
            return Err(net::Error::Cancelled);
        }
        // A gateway ending in .99 answers nobody.
        if matches!(address, Address::Manual { gateway, .. } if gateway.octets()[3] == 99) {
            return Err(net::Error::NoAddress);
        }
        self.lock().fixed = Some(address.clone());
        Ok(())
    }

    fn is_fixed(&self, _link: Link) -> bool {
        matches!(self.lock().fixed, Some(Address::Manual { .. }))
    }

    fn bluetooth(&self) -> Result<bt::State, bt::Error> {
        let mut world = self.lock();
        if !world.bluetooth {
            return Err(bt::Error::Unavailable);
        }
        let found = [
            ("F1:00:00:00:00:03", "Télécommande salon", Kind::Remote),
            ("F1:00:00:00:00:04", "Clavier Compact", Kind::Keyboard),
            (SPEAKER, "Enceinte Patio", Kind::Headphones),
            ("F1:00:00:00:00:06", "Manette Arcade", Kind::Gamepad),
        ];
        if let Some(since) = world.search {
            // One more device each time a delay elapses.
            let shown = (since.elapsed().as_millis() / self.delay.as_millis().max(1)) as usize;
            for (address, name, kind) in found.into_iter().take(shown) {
                if !world.devices.iter().any(|d| d.address == address) {
                    world.devices.push(device(address, name, kind, false));
                }
            }
        }
        Ok(bt::State { powered: Some(true), discovering: world.search.is_some(), devices: world.devices.clone() })
    }

    fn search(&self, on: bool) -> Result<(), bt::Error> {
        let mut world = self.lock();
        world.search = on.then(|| world.search.unwrap_or_else(Instant::now));
        if !on {
            world.devices.retain(|d| d.paired);
        }
        Ok(())
    }

    fn setup(&self, address: &str, steps: &Sender<Step>) -> Result<(), bt::Error> {
        let device = self.lock().devices.iter().find(|d| d.address == address).cloned().ok_or(bt::Error::NotFound)?;
        let mut all = vec![Step::Pairing];
        if device.kind == Kind::Keyboard && !device.paired {
            all.push(Step::ShowPasskey("481902".into()));
        }
        all.extend([Step::Trusting, Step::Connecting]);
        if device.kind.is_control() {
            all.push(Step::WaitingInput);
        }
        for step in all {
            let _ = steps.send(step);
            if !self.busy() {
                return Err(bt::Error::Refused);
            }
        }
        if address == SPEAKER {
            return Err(bt::Error::ConnectFailed);
        }
        for d in self.lock().devices.iter_mut().filter(|d| d.address == address) {
            (d.paired, d.connected, d.ready) = (true, true, true);
        }
        let _ = steps.send(Step::Ready);
        let added = self.inputs().into_iter().filter(|d| d.address == address);
        if let Some((tx, _)) = &self.lock().input {
            added.for_each(|d| drop(tx.send(input::Event::Added(d))));
        }
        Ok(())
    }

    fn cancel_setup(&self, _address: &str) {
        self.cancels.fetch_add(1, Ordering::SeqCst);
    }

    fn rename(&self, address: &str, name: &str) -> Result<(), bt::Error> {
        self.lock().devices.iter_mut().filter(|d| d.address == address).for_each(|d| d.name = name.into());
        Ok(())
    }

    fn forget_device(&self, address: &str, controls: &[&str]) -> Result<(), bt::Error> {
        // The rule of `Bluetooth::forget`.
        if !controls.is_empty() && controls.iter().all(|c| *c == address) {
            return Err(bt::Error::LastControl);
        }
        self.lock().devices.retain(|d| d.address != address);
        Ok(())
    }

    fn storage(&self) -> Storage {
        Storage { data: self.folder.0.clone(), state: self.folder.0.join("state") }
    }

    fn fan(&self) -> Fan {
        Fan { pins: self.folder.0.join("pins"), file: self.folder.0.join("fan"), model: self.folder.0.join("model") }
    }

    fn updates(&self) -> Updates {
        let at = |name| self.folder.0.join(name);
        let (flags, status, result, release) = (at("update"), at("status"), at("result"), at("release"));
        Updates { flags, status, result, release, installing: at("installing") }
    }

    fn own_server(&self) -> Option<Own> {
        Some(self.lock().own.clone())
    }

    fn holds_server(&self) -> bool {
        self.lock().own.installed
    }

    fn host(&self, on: bool) -> bool {
        self.lock().own.on = on;
        true
    }

    fn delete_server(&self) -> bool {
        self.busy();
        self.lock().own = Own::default();
        true
    }

    fn server_updates(&self) -> Updates {
        let at = |name| self.folder.0.join("server").join(name);
        Updates { flags: at("flags"), status: at("status"), result: at("result"), installing: at("installing"), ..Updates::server() }
    }

    fn disks(&self) -> Vec<Disk> {
        self.lock().disks.clone()
    }

    fn shares(&self) -> Vec<Share> {
        self.lock().shares.clone()
    }

    fn eject(&self, disk: &str) -> Result<(), Problem> {
        self.busy();
        self.lock().disks.retain(|d| d.name != disk);
        Ok(())
    }

    fn set_writable(&self, disk: &str, on: bool) -> Result<(), Problem> {
        self.lock().disks.iter_mut().filter(|d| d.name == disk).for_each(|d| d.writable = on);
        Ok(())
    }

    /// A guest share, one behind a password, one that is gone, an empty one, and two with the same name.
    fn machines(&self) -> Vec<Machine> {
        self.busy();
        if self.lock().alone {
            return Vec::new();
        }
        let known = [
            (20, "NAS du salon", "nas"),
            (31, "PC-BUREAU", "computer"),
            (1, "Routeur", "unknown"),
            (40, "disque", "nas"),
            (41, "disque", "nas"),
        ];
        known.map(|(end, name, kind)| Machine { address: format!("192.0.2.{end}"), name: name.into(), kind: kind.into() }).into()
    }

    fn folders(&self, address: &str, user: &str, password: &str) -> Result<Vec<Folder>, Problem> {
        self.busy();
        match address {
            "192.0.2.1" => Ok(Vec::new()),
            "192.0.2.40" => Err(Problem::Unreachable),
            "192.0.2.31" if user.is_empty() || password != PASSWORD => Err(Problem::Denied),
            _ => Ok(["Films", "Musique", "Photos", "Séries"].map(|path| Folder { kind: "smb".into(), path: path.into() }).into()),
        }
    }

    fn add_share(&self, share: &NewShare) -> Result<(), Problem> {
        self.busy();
        if !share.user.is_empty() && share.password != PASSWORD {
            return Err(Problem::Denied);
        }
        let added =
            Share { name: share.name().into(), host: share.host.clone(), path: share.path.clone(), mounted: true, problem: String::new() };
        self.lock().shares.push(added);
        Ok(())
    }

    fn accept_share(&self, name: &str) -> Result<(), Problem> {
        self.busy();
        for share in self.lock().shares.iter_mut().filter(|s| s.name == name) {
            (share.mounted, share.problem) = (true, String::new());
        }
        Ok(())
    }

    fn remove_share(&self, name: &str) -> Result<(), Problem> {
        self.lock().shares.retain(|s| s.name != name);
        Ok(())
    }

    fn set_time_zone(&self, zone: &str) {
        eprintln!("fake: time zone {zone}");
    }

    fn log(&self) -> Vec<String> {
        (1..=80).map(|i| format!("Dec 24 10:{:02} box fliks-tv[412]: line {i} of an invented log", i % 60)).collect()
    }

    fn phone_offered(&self) -> bool {
        self.phone
    }

    fn cec(&self) -> Arc<dyn cec::Adapter> {
        Arc::new(Tv { french: self.french_tv.into() })
    }

    fn has_cec(&self) -> bool {
        self.cec
    }

    fn find_tvs(&self, _offer: tvs::Offer) -> Vec<tvs::Tv> {
        thread::sleep(self.delay);
        vec![tvs::Tv { id: "fake".into(), name: "LG OLED48".into(), address: "192.0.2.8".into(), ..tvs::Tv::default() }]
    }

    fn pair_tv(&self, tv: &tvs::Tv, offer: tvs::Offer, _wanted: &dyn Fn() -> bool) -> tvs::Result<(tvs::Tv, Vec<tvs::TvApp>)> {
        thread::sleep(self.delay);
        self.tv_apps(&tvs::Tv { key: "fake".into(), ..tv.clone() }, offer)
    }

    fn tv_apps(&self, tv: &tvs::Tv, _offer: tvs::Offer) -> tvs::Result<(tvs::Tv, Vec<tvs::TvApp>)> {
        let app = |(n, title): (u32, &str)| tvs::TvApp {
            id: format!("fake.{n}"),
            title: title.into(),
            color: format!("#{:06x}", 0x33_55_77 * n),
            ..tvs::TvApp::default()
        };
        Ok((tv.clone(), (1..).zip(["Channels", "Films", "Replay", "Sport", "Kids", "Radio", "News"]).map(app).collect()))
    }

    fn tv_icon(&self, _tv: &tvs::Tv, _app: &tvs::TvApp) -> Option<Vec<u8>> {
        let mut icon = std::io::Cursor::new(Vec::new());
        let dot = image::RgbaImage::from_fn(130, 130, |x, y| {
            let inside = (x as i32 - 65).pow(2) + (y as i32 - 65).pow(2) < 2500;
            image::Rgba([255, 255, 255, if inside { 255 } else { 0 }])
        });
        dot.write_to(&mut icon, image::ImageFormat::Png).ok()?;
        Some(icon.into_inner())
    }

    fn restart(&self) -> bool {
        eprintln!("fake: restart");
        true
    }

    fn inputs(&self) -> Vec<input::Device> {
        let world = self.lock();
        let controls = world.devices.iter().filter(|d| d.ready && d.kind.is_control());
        controls
            .map(|d| input::Device {
                node: "fake".into(),
                name: d.name.clone(),
                id: FIRE_TV,
                address: d.address.clone(),
                cec: false,
                navigates: true,
                headset: false,
                gamepad: false,
            })
            .collect()
    }

    fn input(&self, maps: Arc<RwLock<UserMaps>>) -> (Receiver<input::Event>, bool) {
        if self.real_input {
            return super::watch_input(maps);
        }
        let (tx, rx) = channel();
        self.lock().input = Some((tx, maps));
        (rx, false)
    }

    #[cfg(feature = "dev")]
    fn command(&self, command: &str, arg: &str) {
        match command {
            "cable" => self.lock().cable = arg == "on",
            // Signals move, one network goes and another comes: the list must not jump.
            "shuffle" => {
                let mut world = self.lock();
                let count = world.networks.len() as u8;
                for (i, n) in world.networks.iter_mut().enumerate() {
                    n.signal = 25 + (i as u8 + count / 2) % count * 12;
                }
                world.networks.retain(|n| n.ssid != b"Bureau");
                if !world.networks.iter().any(|n| n.ssid == b"Voisin") {
                    world.networks.push(network("Voisin", 95, Security::Wpa2, false));
                }
            }
            "alone" => self.lock().alone = arg == "on",
            // What the fetcher says of the server, as in its file, or "installed".
            "server" if arg == "installed" => self.lock().own.installed = true,
            "step" => {
                use fliks_system::hosting::Step as Start;
                self.lock().own.step = match arg {
                    "creating" => Start::Creating,
                    "writing" => Start::Writing,
                    _ => Start::Starting,
                }
            }
            "server" => {
                let _ = fs::create_dir_all(self.folder.0.join("server"));
                let _ = fs::write(self.folder.0.join("server/status"), arg.replace(',', "\n"));
                // Heard, as the one that brings the updates does.
                for flag in ["check", "now", "retry"] {
                    let _ = fs::remove_file(self.folder.0.join("server/flags").join(flag));
                }
            }
            "press" => self.press(arg.parse().unwrap_or(0), 0),
            "hold" => self.press(arg.parse().unwrap_or(0), 4),
            _ => println!("unknown command: {command}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_saved_password_is_asked_again() {
        let fake = Fake::new("stale", Duration::ZERO);
        assert_eq!(fake.join(b"Salon", Security::Wpa2, None, false), Err(net::Error::WrongPassword));
        fake.join(b"Salon", Security::Wpa2, Some(PASSWORD), false).unwrap();
    }

    #[test]
    fn a_wrong_password_keeps_the_previous_network() {
        let fake = Fake::new("", Duration::ZERO);
        assert_eq!(fake.join(b"Salon", Security::Wpa2, Some("lumiere-43"), false), Err(net::Error::WrongPassword));
        assert_eq!(fake.network().unwrap().wifi.unwrap().connected.unwrap().ssid, b"Maison");
        fake.join(b"Salon", Security::Wpa2, Some(PASSWORD), false).unwrap();
        assert_eq!(fake.network().unwrap().wifi.unwrap().connected.unwrap().ssid, b"Salon");
    }
}
