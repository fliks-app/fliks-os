mod common;

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use common::{Bus, Managed, Props, object, path, props, v};
use fliks_system::network::{Address, Error, Link, Network, Security};
use zbus::blocking::Connection;
use zbus::interface;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const ETH: &str = "/org/freedesktop/NetworkManager/Devices/1";
const WLAN: &str = "/org/freedesktop/NetworkManager/Devices/2";
const PROFILES: usize = 6;

type Settings = HashMap<String, Props>;

#[derive(Default)]
struct Nm {
    profiles: Vec<Option<Settings>>,
    /// The next activations end as (device state, reason); `None` never ends.
    outcomes: VecDeque<Option<(u32, u32)>>,
    log: Vec<String>,
    active: usize,
    connected: bool,
    /// The active connection the device is on.
    current: usize,
    activations: usize,
    /// Someone else's connection wins the next activation.
    foreign: bool,
    /// Cancels this as soon as the saved networks are read.
    cancel_on_list: Option<Network>,
}

fn profile_path(i: usize) -> String {
    format!("{ROOT}/Settings/{i}")
}

fn text(settings: &Settings, group: &str, key: &str) -> String {
    settings[group][key].downcast_ref::<String>().unwrap()
}

fn profile(ssid: &str, psk: &str) -> Settings {
    HashMap::from([
        ("connection".into(), props([("type", v("802-11-wireless"))])),
        ("802-11-wireless".into(), props([("ssid", v(ssid.as_bytes().to_vec()))])),
        ("802-11-wireless-security".into(), props([("psk", v(psk))])),
        ("ipv4".into(), props([("method", v("auto"))])),
    ])
}

#[derive(Clone)]
struct Fake {
    nm: Arc<Mutex<Nm>>,
    conn: Arc<OnceLock<Connection>>,
}

impl Fake {
    fn activate(&self, device: &str, index: usize) -> OwnedObjectPath {
        let (outcome, activation) = {
            let mut nm = self.nm.lock().unwrap();
            nm.log.push(format!("activate {index}"));
            let outcome = nm.outcomes.pop_front().unwrap_or(Some((100, 0)));
            nm.activations += 1;
            let activation = nm.activations + 1;
            if device == WLAN && !std::mem::take(&mut nm.foreign) {
                nm.current = activation;
                if matches!(outcome, Some((100, _))) {
                    (nm.active, nm.connected) = (index, true);
                }
            }
            (outcome, activation)
        };
        let (conn, device) = (self.conn.get().unwrap().clone(), device.to_string());
        thread::spawn(move || {
            if let Some((state, reason)) = outcome {
                for (new, reason) in [(40, 0), (state, reason)] {
                    conn.emit_signal(
                        None::<()>,
                        device.as_str(),
                        "org.freedesktop.NetworkManager.Device",
                        "StateChanged",
                        &(new, 30u32, reason),
                    )
                    .unwrap();
                }
            }
        });
        active_path(activation)
    }
}

fn active_path(i: usize) -> OwnedObjectPath {
    path(&format!("{ROOT}/Active/{i}"))
}

struct Manager(Fake);
struct Root(Fake);
struct Store(Fake);
struct Profile(Fake, usize);
struct Wireless(Fake);

#[interface(name = "org.freedesktop.DBus.ObjectManager")]
impl Manager {
    fn get_managed_objects(&self) -> Managed {
        let nm = self.0.nm.lock().unwrap();
        let mut all = Managed::new();
        object(&mut all, ROOT, [(NM, props([("WirelessEnabled", v(true))]))]);
        let device = |kind: u32, state: u32, active: &str, ip: &str| {
            props([("DeviceType", v(kind)), ("State", v(state)), ("ActiveConnection", v(path(active))), ("Ip4Config", v(path(ip)))])
        };
        object(
            &mut all,
            ETH,
            [
                ("org.freedesktop.NetworkManager.Device", device(1, 20, "/", "/")),
                ("org.freedesktop.NetworkManager.Device.Wired", props([("Carrier", v(false))])),
            ],
        );
        let aps: Vec<_> = (1..=4).map(|i| path(&format!("{ROOT}/AccessPoint/{i}"))).collect();
        let current = match nm.current {
            0 => path("/"),
            i => active_path(i),
        };
        let (state, active, ip) =
            if nm.connected { (100, current.as_str(), "/org/freedesktop/NetworkManager/IP4/1") } else { (30, current.as_str(), "/") };
        object(
            &mut all,
            WLAN,
            [
                ("org.freedesktop.NetworkManager.Device", device(2, state, active, ip)),
                (
                    "org.freedesktop.NetworkManager.Device.Wireless",
                    props([("AccessPoints", v(aps)), ("ActiveAccessPoint", v(path(&format!("{ROOT}/AccessPoint/1"))))]),
                ),
            ],
        );
        // name, strength, privacy flag, RSN flags
        let access_points = [("home", 40u8, 1u32, 0x188u32), ("home", 70, 1, 0x188), ("cafe", 90, 0, 0), ("office", 50, 1, 0x288)];
        for (i, (ssid, strength, flags, rsn)) in access_points.into_iter().enumerate() {
            object(
                &mut all,
                &format!("{ROOT}/AccessPoint/{}", i + 1),
                [(
                    "org.freedesktop.NetworkManager.AccessPoint",
                    props([
                        ("Ssid", v(ssid.as_bytes().to_vec())),
                        ("Strength", v(strength)),
                        ("Flags", v(flags)),
                        ("WpaFlags", v(0u32)),
                        ("RsnFlags", v(rsn)),
                    ]),
                )],
            );
        }
        object(
            &mut all,
            current.as_str(),
            [("org.freedesktop.NetworkManager.Connection.Active", props([("Connection", v(path(&profile_path(nm.active))))]))],
        );
        let entry = |address: &str| HashMap::from([("address".to_string(), v(address)), ("prefix".to_string(), v(24u32))]);
        object(
            &mut all,
            "/org/freedesktop/NetworkManager/IP4/1",
            [(
                "org.freedesktop.NetworkManager.IP4Config",
                props([
                    ("AddressData", v(vec![entry("10.0.0.5")])),
                    ("Gateway", v("10.0.0.1")),
                    ("NameserverData", v(vec![entry("10.0.0.2")])),
                ]),
            )],
        );
        all
    }
}

#[interface(name = "org.freedesktop.NetworkManager")]
impl Root {
    fn activate_connection(&self, connection: OwnedObjectPath, device: OwnedObjectPath, _specific: OwnedObjectPath) -> OwnedObjectPath {
        let index = connection.rsplit('/').next().unwrap().parse().unwrap();
        self.0.activate(&device, index)
    }

    fn deactivate_connection(&self, _active: OwnedObjectPath) {
        self.0.nm.lock().unwrap().log.push("deactivate".into());
    }

    fn add_and_activate_connection2(
        &self,
        connection: Settings,
        device: OwnedObjectPath,
        _specific: OwnedObjectPath,
        options: Props,
    ) -> (OwnedObjectPath, OwnedObjectPath, Props) {
        assert_eq!(options["persist"].downcast_ref::<String>().unwrap(), "volatile");
        let index = {
            let mut nm = self.0.nm.lock().unwrap();
            nm.profiles.push(Some(connection));
            nm.profiles.len() - 1
        };
        let active = self.0.activate(&device, index);
        (path(&profile_path(index)), active, Props::new())
    }
}

#[interface(name = "org.freedesktop.NetworkManager.Settings")]
impl Store {
    fn add_connection(&self, connection: Settings) -> OwnedObjectPath {
        let mut nm = self.0.nm.lock().unwrap();
        nm.profiles.push(Some(connection));
        let index = nm.profiles.len() - 1;
        nm.log.push(format!("add {index}"));
        path(&profile_path(index))
    }

    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        let mut nm = self.0.nm.lock().unwrap();
        if let Some(network) = nm.cancel_on_list.take() {
            network.cancel();
        }
        (0..nm.profiles.len()).filter(|&i| nm.profiles[i].is_some()).map(|i| path(&profile_path(i))).collect()
    }
}

#[interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl Profile {
    fn get_settings(&self) -> zbus::fdo::Result<Settings> {
        let nm = self.0.nm.lock().unwrap();
        let settings = nm.profiles.get(self.1).and_then(|p| p.as_ref()).ok_or(zbus::fdo::Error::UnknownObject("gone".into()))?;
        // Like NetworkManager, never hand the secrets out.
        Ok(settings
            .iter()
            .map(|(name, p)| {
                let shown = p.iter().filter(|(k, _)| *k != "psk");
                (name.clone(), shown.map(|(k, v)| (k.clone(), v.try_clone().unwrap())).collect())
            })
            .collect())
    }

    fn update2(&self, settings: Settings, flags: u32, _args: HashMap<String, OwnedValue>) -> Props {
        assert_eq!(flags, 1, "to disk");
        let mut nm = self.0.nm.lock().unwrap();
        nm.log.push(format!("save {}", self.1));
        let current = nm.profiles[self.1].as_mut().unwrap();
        for (name, group) in settings {
            current.insert(name, group);
        }
        Props::new()
    }

    fn delete(&self) {
        let mut nm = self.0.nm.lock().unwrap();
        nm.log.push(format!("delete {}", self.1));
        nm.profiles[self.1] = None;
    }
}

#[interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl Wireless {
    fn request_scan(&self, _options: Props) {
        self.0.nm.lock().unwrap().log.push("scan".into());
    }
}

/// A box connected to "old", with "home" already known under an old password.
fn setup() -> (Bus, Fake, Network) {
    let bus = Bus::start();
    let nm = Nm {
        profiles: vec![Some(profile("old", "oldpassword")), Some(profile("home", "stale-password"))],
        connected: true,
        current: 1,
        ..Nm::default()
    };
    let fake = Fake { nm: Arc::new(Mutex::new(nm)), conn: Arc::default() };
    let mut server = bus
        .builder()
        .serve_at("/org/freedesktop", Manager(fake.clone()))
        .and_then(|b| b.serve_at(ROOT, Root(fake.clone())))
        .and_then(|b| b.serve_at(format!("{ROOT}/Settings"), Store(fake.clone())))
        .and_then(|b| b.serve_at(WLAN, Wireless(fake.clone())))
        .unwrap();
    for i in 0..PROFILES {
        server = server.serve_at(profile_path(i), Profile(fake.clone(), i)).unwrap();
    }
    fake.conn.set(server.name(NM).unwrap().build().unwrap()).unwrap();
    let network = Network::new(bus.connect());
    (bus, fake, network)
}

/// Waits for the fake to have logged `entry`.
fn logged(fake: &Fake, entry: &str) {
    while !fake.nm.lock().unwrap().log.iter().any(|l| l == entry) {
        thread::sleep(Duration::from_millis(10));
    }
}

fn saved(fake: &Fake) -> Vec<(usize, String)> {
    let nm = fake.nm.lock().unwrap();
    nm.profiles.iter().enumerate().filter_map(|(i, p)| Some((i, text(p.as_ref()?, "connection", "type")))).collect()
}

fn log(fake: &Fake) -> Vec<String> {
    std::mem::take(&mut fake.nm.lock().unwrap().log)
}

#[test]
fn state_and_nearby_networks() {
    let (_bus, fake, network) = setup();
    let state = network.state().unwrap();
    assert_eq!(state.active, Some(Link::Wifi));
    assert!(!state.ethernet.unwrap().plugged);
    let wifi = state.wifi.unwrap();
    assert_eq!(wifi.connected.unwrap().signal, 40);
    assert_eq!(wifi.ip.addresses, [(Ipv4Addr::new(10, 0, 0, 5), 24)]);
    assert_eq!((wifi.ip.gateway, wifi.ip.dns), (Some(Ipv4Addr::new(10, 0, 0, 1)), vec![Ipv4Addr::new(10, 0, 0, 2)]));

    let list: Vec<_> = network.nearby().unwrap().into_iter().map(|n| (n.ssid, n.signal, n.security, n.known, n.connected)).collect();
    assert_eq!(
        list,
        [
            (b"cafe".to_vec(), 90, Security::Open, false, false),
            (b"home".to_vec(), 70, Security::Wpa2, true, true),
            (b"office".to_vec(), 50, Security::Unsupported, false, false),
            // Saved and not in range.
            (b"old".to_vec(), 0, Security::Wpa2, true, false),
        ]
    );
    network.scan().unwrap();
    assert_eq!(log(&fake), ["scan"]);
}

#[test]
fn a_new_password_replaces_the_profile_only_once_it_works() {
    let (_bus, fake, network) = setup();
    network.join(b"home", Security::Wpa2, Some("new-password"), false).unwrap();
    assert_eq!(log(&fake), ["activate 2", "save 2", "delete 1"]);
    let nm = fake.nm.lock().unwrap();
    assert_eq!(text(nm.profiles[2].as_ref().unwrap(), "802-11-wireless-security", "psk"), "new-password");
}

#[test]
fn a_failed_join_leaves_nothing_behind_and_goes_back() {
    let (_bus, fake, mut network) = setup();
    for (outcome, error) in [((120, 7), Error::WrongPassword), ((120, 17), Error::NoAddress), ((120, 1), Error::Refused)] {
        fake.nm.lock().unwrap().outcomes.push_back(Some(outcome));
        assert_eq!(network.join(b"home", Security::Wpa2, Some("new-password"), false), Err(error));
        let calls = log(&fake);
        let new = fake.nm.lock().unwrap().profiles.len() - 1;
        assert_eq!(calls, [format!("activate {new}"), format!("delete {new}"), "activate 0".to_string()]);
    }
    network.timeout = Duration::from_millis(300);
    fake.nm.lock().unwrap().outcomes.push_back(None);
    assert_eq!(network.join(b"nowhere", Security::Wpa3, Some("secret"), true), Err(Error::Timeout));
    assert_eq!(saved(&fake).iter().map(|p| p.0).collect::<Vec<_>>(), [0, 1]);
}

#[test]
fn what_cannot_be_joined_is_not_tried() {
    let (_bus, fake, network) = setup();
    let join = |ssid: &str, security, password| network.join(ssid.as_bytes(), security, password, false);
    assert_eq!(join("office", Security::Unsupported, None), Err(Error::Unsupported));
    // A hidden one says what it takes itself.
    assert_eq!(network.join(b"office", Security::Wpa2, Some("password1"), true), Err(Error::Unsupported));
    assert_eq!(join("home", Security::Wpa2, Some("short")), Err(Error::WrongPassword));
    assert_eq!(join("gone", Security::Open, None), Err(Error::NotFound));
    assert!(log(&fake).is_empty());
}

#[test]
fn a_known_network_needs_no_password_and_can_be_forgotten() {
    let (_bus, fake, network) = setup();
    network.join(b"home", Security::Wpa2, None, false).unwrap();
    assert_eq!(log(&fake), ["activate 1"]);
    network.forget(b"home").unwrap();
    assert_eq!(network.forget(b"home"), Err(Error::NotFound));
    assert_eq!(saved(&fake).len(), 1);
}

#[test]
fn a_fixed_address_that_fails_is_undone() {
    let (_bus, fake, network) = setup();
    let manual = Address::Manual {
        address: Ipv4Addr::new(10, 0, 0, 9),
        prefix: 24,
        gateway: Ipv4Addr::new(10, 0, 0, 1),
        dns: vec![Ipv4Addr::new(10, 0, 0, 2)],
    };
    let method = || text(fake.nm.lock().unwrap().profiles[0].as_ref().unwrap(), "ipv4", "method");
    network.set_address(Link::Wifi, &manual).unwrap();
    assert_eq!((method().as_str(), log(&fake)), ("manual", vec!["save 0".to_string(), "activate 0".to_string()]));
    network.set_address(Link::Wifi, &Address::Auto).unwrap();
    log(&fake);
    fake.nm.lock().unwrap().outcomes.push_back(Some((120, 5)));
    assert_eq!(network.set_address(Link::Wifi, &manual), Err(Error::NoAddress));
    assert_eq!(method(), "auto");
    assert_eq!(log(&fake), ["save 0", "activate 0", "save 0", "activate 0"]);
}

#[test]
fn no_network_manager() {
    let bus = Bus::start();
    assert_eq!(Network::new(bus.connect()).state(), Err(Error::Unavailable));
}

#[test]
fn a_saved_password_that_changed_is_reported_as_wrong() {
    let (_bus, fake, network) = setup();
    fake.nm.lock().unwrap().outcomes.push_back(Some((120, 7)));
    assert_eq!(network.join(b"home", Security::Wpa2, None, false), Err(Error::WrongPassword));
}

#[test]
fn a_second_attempt_waits_for_the_first() {
    let (bus, fake, mut network) = setup();
    network.timeout = Duration::from_millis(500);
    let second = Network::new(bus.connect());
    fake.nm.lock().unwrap().outcomes.push_back(None);
    let first = thread::spawn(move || network.join(b"home", Security::Wpa2, None, false));
    logged(&fake, "activate 1");
    second.join(b"cafe", Security::Open, None, false).unwrap();
    assert_eq!(first.join().unwrap(), Err(Error::Timeout));
    // The first one and its way back, then only the second.
    assert_eq!(log(&fake)[..3], ["activate 1", "activate 0", "activate 2"]);
}

#[test]
fn another_connection_coming_up_is_not_ours() {
    let (_bus, fake, mut network) = setup();
    network.timeout = Duration::from_millis(500);
    fake.nm.lock().unwrap().foreign = true;
    assert_eq!(network.join(b"home", Security::Wpa2, None, false), Err(Error::Timeout));
}

#[test]
fn an_early_cancel_is_not_lost() {
    let (_bus, fake, network) = setup();
    fake.nm.lock().unwrap().cancel_on_list = Some(network.clone());
    assert_eq!(network.join(b"home", Security::Wpa2, None, false), Err(Error::Cancelled));
}

#[test]
fn cancelling_a_saved_network_with_nothing_to_go_back_to_stops_it() {
    let (_bus, fake, network) = setup();
    {
        let mut nm = fake.nm.lock().unwrap();
        (nm.connected, nm.current) = (false, 0);
        nm.outcomes.push_back(None);
    }
    let joining = network.clone();
    let attempt = thread::spawn(move || joining.join(b"home", Security::Wpa2, None, false));
    logged(&fake, "activate 1");
    network.cancel();
    assert_eq!(attempt.join().unwrap(), Err(Error::Cancelled));
    assert_eq!(log(&fake), ["activate 1", "deactivate"]);
}

#[test]
fn a_network_out_of_reach_is_saved_without_being_tried() {
    let (_bus, fake, network) = setup();
    assert_eq!(network.add(b"cabin", Some("short")), Err(Error::WrongPassword));
    network.add(b"cabin", Some("cabin-password")).unwrap();
    // Added, never activated: the connection in use stays.
    assert_eq!(log(&fake), ["add 2"]);
    assert!(network.nearby().unwrap().iter().any(|n| n.ssid == b"cabin" && n.known && n.away), "it can be forgotten");
    let nm = fake.nm.lock().unwrap();
    let added = nm.profiles[2].as_ref().unwrap();
    assert_eq!(text(added, "802-11-wireless-security", "psk"), "cabin-password");
    // Left to NetworkManager, which connects by itself: nothing turns that off.
    assert!(!added["connection"].contains_key("autoconnect"));
}

#[test]
fn saving_again_replaces_the_profile_but_never_the_one_in_use() {
    let (_bus, fake, network) = setup();
    network.add(b"home", Some("new-password")).unwrap();
    assert_eq!(log(&fake), ["add 2", "delete 1"]);
    fake.nm.lock().unwrap().active = 2;
    assert_eq!(network.add(b"home", Some("other-password")), Err(Error::InUse));
    assert!(log(&fake).is_empty());
}
