//! Fake BlueZ and NetworkManager on a private bus, a fake Fliks server, and the phone's side of GATT.

#[path = "../../../system/tests/common/mod.rs"]
pub mod common;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use common::{Bus, Managed, Props, object, path, props, v};
use fliks_core::api::Client;
use fliks_setup::{Config, Setup, Status, Timing};
use fliks_system::hosting::{Host, Own};
use fliks_system::network::Network;
pub use fliks_system::updates::{Reason, State as Brought};
use serde_json::Value;
use zbus::blocking::Connection;
use zbus::interface;
use zbus::message::Header;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const WLAN: &str = "/org/freedesktop/NetworkManager/Devices/2";
const ETH: &str = "/org/freedesktop/NetworkManager/Devices/1";
const ADAPTER: &str = "/org/bluez/hci0";

#[derive(Default)]
pub struct Options {
    pub ethernet: bool,
    /// What bringing the box's own server says, step by step. Empty: this box cannot host.
    pub hosts: Vec<Brought>,
}

/// The box's own server: installed once every step was read.
#[derive(Default)]
pub struct FakeHost {
    url: String,
    able: bool,
    brought: Mutex<Vec<Brought>>,
    pub on: AtomicBool,
}

impl Host for FakeHost {
    fn own(&self) -> Option<Own> {
        let installed = self.brought.lock().unwrap().is_empty();
        self.able.then(|| Own { installed, on: self.on.load(Ordering::SeqCst), code: "305871".into(), ..Own::default() })
    }

    fn turn(&self, on: bool) -> bool {
        self.on.store(on, Ordering::SeqCst);
        true
    }

    fn brought(&self) -> Brought {
        let mut steps = self.brought.lock().unwrap();
        match steps.first().copied() {
            Some(failed @ Brought::Failed(_)) => failed,
            Some(_) => steps.remove(0),
            None => Brought::Current,
        }
    }

    fn bring(&self) {}

    fn url(&self) -> &str {
        &self.url
    }
}

#[derive(Default)]
struct World {
    log: Vec<String>,
    /// The sender of the registered GATT application, and its agent.
    app: String,
    agent: String,
    /// The next activations end as (device state, reason).
    outcomes: VecDeque<(u32, u32)>,
    activations: usize,
    connected: bool,
    ethernet: bool,
    approval: &'static str,
    pairable: bool,
    /// How long a Wi-Fi activation and a status answer take.
    join_delay: Duration,
    status_delay: Duration,
    /// Every request the fake server got.
    requests: Vec<String>,
}

#[derive(Clone)]
struct Shared(Arc<Mutex<World>>);

pub struct FakeBox {
    bus: Bus,
    /// The central: what a phone does goes through here.
    conn: Connection,
    world: Shared,
    pub server: String,
    pub client: Arc<Client>,
    pub host: Arc<FakeHost>,
}

pub fn session_file(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!("fliks-setup-{}-{name}-{n}/session.json", std::process::id()))
}

impl FakeBox {
    pub fn start(options: Options) -> Self {
        let bus = Bus::start();
        let world = Shared(Arc::new(Mutex::new(World { ethernet: options.ethernet, approval: "pending", ..World::default() })));
        let signals = Arc::new(OnceLock::new());
        let conn = bus
            .builder()
            .serve_at("/", BluezObjects)
            .and_then(|b| b.serve_at("/org/bluez", Agents(world.clone())))
            .and_then(|b| b.serve_at(ADAPTER, Adapter(world.clone())))
            .and_then(|b| b.serve_at(ADAPTER, Gatt(world.clone())))
            .and_then(|b| b.serve_at(ADAPTER, Advertising(world.clone())))
            .and_then(|b| b.serve_at("/org/freedesktop", NmObjects(world.clone())))
            .and_then(|b| b.serve_at(ROOT, Nm(world.clone(), signals.clone())))
            .and_then(|b| b.serve_at(format!("{ROOT}/Settings"), Store))
            .and_then(|b| b.serve_at(format!("{ROOT}/Settings/0"), Profile))
            .and_then(|b| b.serve_at(WLAN, Wireless))
            .and_then(|b| b.name("org.bluez"))
            .and_then(|b| b.name(NM))
            .and_then(|b| b.build())
            .unwrap();
        signals.set(conn.clone()).unwrap();
        let fliks = serve(world.clone());
        let client = Arc::new(Client::open(session_file("box")).unwrap());
        let host = Arc::new(FakeHost {
            url: fliks.clone(),
            able: !options.hosts.is_empty(),
            brought: Mutex::new(options.hosts),
            ..FakeHost::default()
        });
        Self { conn, bus, world, server: fliks, client, host }
    }

    pub fn pairable(&self) -> bool {
        self.world.0.lock().unwrap().pairable
    }

    /// With the waits shortened.
    pub fn setup(&self, timing: Timing) -> (Setup, Receiver<Status>) {
        self.setup_as(Timing {
            linger: Duration::from_millis(500),
            code_poll: Duration::from_millis(50),
            server_retry: Duration::from_millis(10),
            tick: Duration::from_millis(20),
            ..timing
        })
    }

    pub fn setup_as(&self, timing: Timing) -> (Setup, Receiver<Status>) {
        let config = Config {
            product: "Fliks Box".into(),
            bus: self.bus.connect(),
            network: Network::new(self.bus.connect()),
            client: self.client.clone(),
            host: self.host.clone(),
            timing,
        };
        Setup::start(config).unwrap()
    }

    fn call<B, R>(&self, to: &str, path: &str, iface: &str, method: &str, body: &B) -> zbus::Result<R>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        self.conn.call_method(Some(to), path, Some(iface), method, body)?.body().deserialize()
    }

    fn app(&self) -> String {
        self.world.0.lock().unwrap().app.clone()
    }

    /// The flags of the command and state characteristics, as BlueZ reads them.
    pub fn flags(&self) -> Vec<Vec<String>> {
        let objects: Managed =
            self.call(&self.app(), "/org/fliks/setup", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", &()).unwrap();
        ["command", "state"]
            .iter()
            .map(|name| {
                let at = path(&format!("/org/fliks/setup/service0/{name}"));
                let flags = objects[&at]["org.bluez.GattCharacteristic1"]["Flags"].try_clone().unwrap();
                Vec::<String>::try_from(flags).unwrap()
            })
            .collect()
    }

    fn characteristic<B, R>(&self, name: &str, method: &str, body: &B) -> zbus::Result<R>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        let at = format!("/org/fliks/setup/service0/{name}");
        self.call(&self.app(), &at, "org.bluez.GattCharacteristic1", method, body)
    }

    pub fn read(&self) -> Value {
        self.read_as("phone")
    }

    /// Read in two pieces, as a small MTU makes BlueZ do.
    pub fn read_as(&self, device: &str) -> Value {
        let at = |offset: u16| HashMap::from([("offset", v(offset)), ("device", v(path(&device_path(device))))]);
        let whole: Vec<u8> = self.characteristic("state", "ReadValue", &(at(0),)).unwrap();
        let rest: Vec<u8> = self.characteristic("state", "ReadValue", &(at(20),)).unwrap();
        assert_eq!(whole[20..], rest[..]);
        serde_json::from_slice(&whole).unwrap()
    }

    fn piece(&self, value: &[u8], offset: u16) {
        let _: () = self.characteristic("command", "WriteValue", &(value, HashMap::from([("offset", v(offset))]))).unwrap();
    }

    pub fn write(&self, command: &Value) {
        self.piece(command.to_string().as_bytes(), 0);
    }

    pub fn write_in_pieces(&self, command: &Value) {
        let bytes = command.to_string().into_bytes();
        self.piece(&bytes[..30], 0);
        self.piece(&bytes[30..], 30);
    }

    pub fn passkey(&self, passkey: u32) {
        self.pairing("phone", passkey);
    }

    pub fn pairing(&self, device: &str, passkey: u32) {
        let agent = self.world.0.lock().unwrap().agent.clone();
        let _: () = self
            .call(&agent, "/org/fliks/setup_agent", "org.bluez.Agent1", "DisplayPasskey", &(path(&device_path(device)), passkey, 0u16))
            .unwrap();
    }

    pub fn accepts_just_works(&self) -> bool {
        let agent = self.world.0.lock().unwrap().agent.clone();
        let agent_path = "/org/fliks/setup_agent";
        let authorization: zbus::Result<()> = self.call(&agent, agent_path, "org.bluez.Agent1", "RequestAuthorization", &(path(ADAPTER),));
        let confirmation: zbus::Result<()> =
            self.call(&agent, agent_path, "org.bluez.Agent1", "RequestConfirmation", &(path(ADAPTER), 1u32));
        authorization.is_ok() || confirmation.is_ok()
    }

    /// Everything registered with and removed from BlueZ, in order.
    pub fn registered(&self) -> Vec<String> {
        self.world.0.lock().unwrap().log.clone()
    }

    pub fn outcome(&self, state: u32, reason: u32) {
        self.world.0.lock().unwrap().outcomes.push_back((state, reason));
    }

    pub fn activations(&self) -> usize {
        self.world.0.lock().unwrap().activations
    }

    pub fn delay(&self, join: Duration, status: Duration) {
        let mut world = self.world.0.lock().unwrap();
        (world.join_delay, world.status_delay) = (join, status);
    }

    /// The requests the fake servers got with this in their first line.
    pub fn requests(&self, part: &str) -> usize {
        self.world.0.lock().unwrap().requests.iter().filter(|r| r.contains(part)).count()
    }

    /// A second Fliks server on the same world.
    pub fn other_server(&self) -> String {
        serve(self.world.clone())
    }

    /// What the server answers about the pending code from now on.
    pub fn approve(&self, status: &'static str) {
        self.world.0.lock().unwrap().approval = status;
    }
}

fn device_path(name: &str) -> String {
    format!("{ADAPTER}/dev_{name}")
}

impl Shared {
    fn log(&self, line: impl Into<String>) {
        self.0.lock().unwrap().log.push(line.into());
    }
}

struct BluezObjects;

#[interface(name = "org.freedesktop.DBus.ObjectManager")]
impl BluezObjects {
    fn get_managed_objects(&self) -> Managed {
        let mut all = Managed::new();
        object(&mut all, ADAPTER, [("org.bluez.Adapter1", props([("Address", v("B8:27:EB:00:4F:2A")), ("Pairable", v(false))]))]);
        all
    }
}

struct Agents(Shared);
struct Adapter(Shared);
struct Gatt(Shared);
struct Advertising(Shared);

#[interface(name = "org.bluez.AgentManager1")]
impl Agents {
    fn register_agent(&self, _agent: OwnedObjectPath, capability: String, #[zbus(header)] header: Header<'_>) {
        self.0.0.lock().unwrap().agent = header.sender().unwrap().to_string();
        self.0.log(format!("agent {capability}"));
    }

    fn request_default_agent(&self, _agent: OwnedObjectPath) {
        self.0.log("default agent");
    }

    fn unregister_agent(&self, _agent: OwnedObjectPath) {
        self.0.log("agent gone");
    }
}

#[interface(name = "org.bluez.Adapter1")]
impl Adapter {
    #[zbus(property)]
    fn set_alias(&mut self, _alias: String) {}

    #[zbus(property)]
    fn alias(&self) -> String {
        String::new()
    }

    #[zbus(property)]
    fn set_powered(&mut self, _on: bool) {}

    #[zbus(property)]
    fn powered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn set_pairable(&mut self, on: bool) {
        self.0.0.lock().unwrap().pairable = on;
    }

    #[zbus(property)]
    fn pairable(&self) -> bool {
        true
    }
}

#[interface(name = "org.bluez.GattManager1")]
impl Gatt {
    fn register_application(&self, _root: OwnedObjectPath, _options: Props, #[zbus(header)] header: Header<'_>) {
        self.0.0.lock().unwrap().app = header.sender().unwrap().to_string();
        self.0.log("application");
    }

    fn unregister_application(&self, _root: OwnedObjectPath) {
        self.0.log("application gone");
    }
}

#[interface(name = "org.bluez.LEAdvertisingManager1")]
impl Advertising {
    async fn register_advertisement(
        &self,
        at: OwnedObjectPath,
        _options: Props,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let body = ("org.bluez.LEAdvertisement1", "LocalName");
        let reply = conn
            .call_method(header.sender().map(|s| s.as_str()), at.as_str(), Some("org.freedesktop.DBus.Properties"), "Get", &body)
            .await?;
        let name = String::try_from(reply.body().deserialize::<OwnedValue>()?).map_err(zbus::Error::from)?;
        self.0.log(format!("advertisement {name}"));
        Ok(())
    }

    fn unregister_advertisement(&self, _at: OwnedObjectPath) {
        self.0.log("advertisement gone");
    }
}

struct NmObjects(Shared);
struct Nm(Shared, Arc<OnceLock<Connection>>);
struct Store;
struct Profile;
struct Wireless;

#[interface(name = "org.freedesktop.DBus.ObjectManager")]
impl NmObjects {
    fn get_managed_objects(&self) -> Managed {
        let world = self.0.0.lock().unwrap();
        let mut all = Managed::new();
        object(&mut all, ROOT, [(NM, props([("WirelessEnabled", v(true))]))]);
        let device = |kind: u32, up: bool, active: &str| {
            let state: u32 = if up { 100 } else { 30 };
            let active = if up { active } else { "/" };
            props([
                ("DeviceType", v(kind)),
                ("State", v(state)),
                ("ActiveConnection", v(path(active))),
                ("Ip4Config", v(path(&format!("{ROOT}/IP4Config/1")))),
            ])
        };
        object(
            &mut all,
            ETH,
            [
                ("org.freedesktop.NetworkManager.Device", device(1, world.ethernet, "/")),
                ("org.freedesktop.NetworkManager.Device.Wired", props([("Carrier", v(world.ethernet))])),
            ],
        );
        let aps: Vec<_> = (1..=3).map(|i| path(&format!("{ROOT}/AccessPoint/{i}"))).collect();
        object(
            &mut all,
            WLAN,
            [
                ("org.freedesktop.NetworkManager.Device", device(2, world.connected, "/active")),
                (
                    "org.freedesktop.NetworkManager.Device.Wireless",
                    props([("AccessPoints", v(aps)), ("ActiveAccessPoint", v(path(&format!("{ROOT}/AccessPoint/1"))))]),
                ),
            ],
        );
        let address = props([("address", v("10.0.0.5")), ("prefix", v(24u32))]);
        object(
            &mut all,
            &format!("{ROOT}/IP4Config/1"),
            [("org.freedesktop.NetworkManager.IP4Config", props([("AddressData", v(vec![address]))]))],
        );
        // name, strength, privacy flag, RSN flags
        for (i, (ssid, strength, flags, rsn)) in
            [("home", 70u8, 1u32, 0x188u32), ("cafe", 30, 0, 0), ("office", 90, 1, 0x288)].into_iter().enumerate()
        {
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
        all
    }
}

#[interface(name = "org.freedesktop.NetworkManager")]
impl Nm {
    fn add_and_activate_connection2(
        &self,
        _connection: HashMap<String, Props>,
        device: OwnedObjectPath,
        _specific: OwnedObjectPath,
        _options: Props,
    ) -> (OwnedObjectPath, OwnedObjectPath, Props) {
        let delay = self.0.0.lock().unwrap().join_delay;
        let (state, reason) = {
            let mut world = self.0.0.lock().unwrap();
            world.activations += 1;
            let outcome = world.outcomes.pop_front().unwrap_or((100, 0));
            world.connected = outcome.0 == 100;
            outcome
        };
        let conn = self.1.get().unwrap().clone();
        thread::spawn(move || {
            thread::sleep(delay);
            conn.emit_signal(None::<()>, &device, "org.freedesktop.NetworkManager.Device", "StateChanged", &(state, 30u32, reason))
                .unwrap();
        });
        (path(&format!("{ROOT}/Settings/0")), path("/active"), Props::new())
    }
}

#[interface(name = "org.freedesktop.NetworkManager.Settings")]
impl Store {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        vec![path(&format!("{ROOT}/Settings/0"))]
    }
}

#[interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl Profile {
    /// A network saved somewhere else: never offered to the phone.
    fn get_settings(&self) -> HashMap<String, Props> {
        HashMap::from([
            ("connection".into(), props([("type", v("802-11-wireless"))])),
            ("802-11-wireless".into(), props([("ssid", v(b"chalet".to_vec()))])),
        ])
    }

    fn update2(&self, _settings: HashMap<String, Props>, _flags: u32, _args: Props) -> Props {
        Props::new()
    }

    fn delete(&self) {}
}

#[interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl Wireless {
    fn request_scan(&self, _options: Props) {}
}

/// The routes of a Fliks server the box uses.
fn serve(world: Shared) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            lines.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                lines.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            lines.read_exact(&mut vec![0; length]).unwrap();
            world.0.lock().unwrap().requests.push(first.clone());
            if first.contains("/pairing/status") {
                let delay = world.0.lock().unwrap().status_delay;
                thread::sleep(delay);
            }
            let (status, body) = match first.rsplit_once(' ').unwrap().0 {
                "GET /api/auth/setup" => (200, r#"{"required":true,"codeRequired":true}"#.to_string()),
                "GET /api/auth/branding" => (200, r#"{"seasonal":[]}"#.to_string()),
                "POST /api/auth/pairing/request" => (201, r#"{"pairingId":"p1","code":"012345","expiresIn":600}"#.to_string()),
                "GET /api/auth/pairing/status?pairingId=p1" => {
                    let status = world.0.lock().unwrap().approval;
                    let tokens = if status == "approved" { r#","accessToken":"a","refreshToken":"r""# } else { "" };
                    (200, format!(r#"{{"status":"{status}"{tokens}}}"#))
                }
                _ => (404, "{}".to_string()),
            };
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    base
}
