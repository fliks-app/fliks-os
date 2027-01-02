//! Bluetooth devices through BlueZ, with our own pairing agent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use zbus::blocking::{Connection, connection::Builder};
#[cfg(target_os = "linux")]
use zbus::interface;
#[cfg(target_os = "linux")]
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

#[cfg(target_os = "linux")]
use crate::bus::{self, Objects, Props, prop, value};
#[cfg(target_os = "linux")]
use crate::input;
#[cfg(target_os = "linux")]
use crate::remotes::{self, DeviceId};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const AGENTS: &str = "org.bluez.AgentManager1";
const AGENT_PATH: &str = "/org/fliks/agent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Remote,
    Keyboard,
    Gamepad,
    Headphones,
    Other,
}

impl Kind {
    /// Whether it controls the box through an input device.
    pub fn is_control(self) -> bool {
        matches!(self, Self::Remote | Self::Keyboard | Self::Gamepad)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub address: String,
    pub name: String,
    pub kind: Kind,
    pub paired: bool,
    pub connected: bool,
    pub battery: Option<u8>,
    /// Usable: connected, and for a control its input device exists.
    pub ready: bool,
    /// Heard by the running search: it is on the air.
    pub seen: bool,
    /// Heard strongly enough to be in this room, close to the box.
    pub near: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// `None` without an adapter.
    pub powered: Option<bool>,
    pub discovering: bool,
    pub devices: Vec<Device>,
}

/// Whether the machine has no Bluetooth at all.
pub fn missing(state: &Result<State, Error>) -> bool {
    match state {
        Ok(state) => state.powered.is_none(),
        Err(error) => *error == Error::Unavailable,
    }
}

/// Progress of `setup`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Pairing,
    /// To type on the keyboard being paired, then Enter.
    ShowPasskey(String),
    Trusting,
    Connecting,
    /// Connected, but its keys would be lost: can take 20 s.
    WaitingInput,
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// No BlueZ or no adapter.
    Unavailable,
    NotFound,
    /// Pairing rejected or cancelled, or no right to do it.
    Refused,
    Timeout,
    ConnectFailed,
    /// Connected, but no input device appeared.
    NoInput,
    /// It is the only working way to control the box.
    LastControl,
    /// Another pairing is running.
    Busy,
    /// Anything else, as the D-Bus error name.
    Bus(String),
}

#[cfg(target_os = "linux")]
impl From<zbus::Error> for Error {
    fn from(error: zbus::Error) -> Self {
        let name = bus::error_name(&error);
        match name.rsplit('.').next().unwrap_or_default() {
            "ServiceUnknown" | "NameHasNoOwner" | "NotReady" => Self::Unavailable,
            "AuthenticationRejected" | "AuthenticationFailed" | "AuthenticationCanceled" | "NotAuthorized" | "AccessDenied" => {
                Self::Refused
            }
            "AuthenticationTimeout" | "timeout" => Self::Timeout,
            "ConnectionAttemptFailed" => Self::ConnectFailed,
            "DoesNotExist" | "UnknownObject" => Self::NotFound,
            _ => Self::Bus(name),
        }
    }
}

#[cfg(target_os = "linux")]
impl From<zbus::fdo::Error> for Error {
    fn from(error: zbus::fdo::Error) -> Self {
        zbus::Error::from(error).into()
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct Bluetooth {
    conn: Connection,
    sys: PathBuf,
    /// How long to wait for the input device of a connected control.
    pub input_timeout: Duration,
    discovery: Arc<AtomicU64>,
    pairing: Arc<Mutex<()>>,
    cancels: Arc<AtomicU64>,
}

#[cfg(target_os = "linux")]
impl Bluetooth {
    pub fn system() -> Result<Self, Error> {
        // Pairing waits for a person: a passkey takes a while to type.
        let conn = Builder::system()?.method_timeout(Duration::from_secs(60)).build()?;
        Ok(Self::new(conn, Path::new(input::SYS)))
    }

    /// `sys` is where input devices are listed, `/sys/class/input` on the box.
    pub fn new(conn: Connection, sys: &Path) -> Self {
        Self {
            conn,
            sys: sys.into(),
            input_timeout: Duration::from_secs(40),
            discovery: Arc::default(),
            pairing: Arc::default(),
            cancels: Arc::default(),
        }
    }

    fn objects(&self) -> Result<Objects, Error> {
        Ok(Objects::load(&self.conn, BLUEZ, "/")?)
    }

    fn call<B>(&self, path: &str, iface: &str, method: &str, body: &B) -> Result<(), Error>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.conn.call_method(Some(BLUEZ), path, Some(iface), method, body)?;
        Ok(())
    }

    fn set(&self, path: &str, iface: &str, name: &str, to: zbus::zvariant::Value<'_>) -> Result<(), Error> {
        self.call(path, "org.freedesktop.DBus.Properties", "Set", &(iface, name, to))
    }

    fn adapter(&self, objects: &Objects) -> Result<String, Error> {
        objects.all(ADAPTER).first().map(|(path, _)| path.to_string()).ok_or(Error::Unavailable)
    }

    fn find<'a>(&self, objects: &'a Objects, address: &str) -> Result<(&'a str, &'a Props), Error> {
        let found = objects.all(DEVICE).into_iter().find(|(_, d)| prop::<String>(d, "Address").is_some_and(|a| a == address));
        found.ok_or(Error::NotFound)
    }

    fn device(&self, objects: &Objects, path: &str, props: &Props) -> Device {
        let flag = |name| prop::<bool>(props, name).unwrap_or(false);
        let address: String = prop(props, "Address").unwrap_or_default();
        let kind = kind(props);
        let connected = flag("Connected");
        Device {
            name: prop(props, "Alias").or_else(|| prop(props, "Name")).unwrap_or_default(),
            kind,
            paired: flag("Paired"),
            connected,
            battery: objects.get(path, BATTERY).and_then(|b| prop(b, "Percentage")),
            ready: connected && (!kind.is_control() || input::has_address(&self.sys, &address)),
            seen: props.contains_key("RSSI"),
            near: prop::<i16>(props, "RSSI").is_some_and(|dbm| dbm >= -65),
            address,
        }
    }

    pub fn state(&self) -> Result<State, Error> {
        let objects = self.objects()?;
        let adapter = objects.all(ADAPTER).first().map(|(_, a)| *a);
        let flag = |name| adapter.and_then(|a| prop::<bool>(a, name));
        let devices = objects
            .all(DEVICE)
            .into_iter()
            // Nameless strangers are beacons and the like.
            .filter(|(_, d)| d.contains_key("Name") || prop(d, "Paired").unwrap_or(false))
            .map(|(path, d)| self.device(&objects, path, d))
            .collect();
        Ok(State { powered: flag("Powered"), discovering: flag("Discovering").unwrap_or(false), devices })
    }

    /// Turning off is refused when every working control in `controls` is a Bluetooth one.
    pub fn set_powered(&self, powered: bool, controls: &[&str]) -> Result<(), Error> {
        let objects = self.objects()?;
        if !powered && !controls.is_empty() && controls.iter().all(|c| self.find(&objects, c).is_ok()) {
            return Err(Error::LastControl);
        }
        let adapter = self.adapter(&objects)?;
        self.set(&adapter, ADAPTER, "Powered", powered.into())
    }

    /// Searches for devices until `limit`, or until `stop_discovery`.
    pub fn start_discovery(&self, limit: Duration) -> Result<(), Error> {
        let adapter = self.adapter(&self.objects()?)?;
        let search = self.discovery.fetch_add(1, Ordering::SeqCst) + 1;
        match self.call(&adapter, ADAPTER, "StartDiscovery", &()) {
            Err(Error::Bus(name)) if name.ends_with("InProgress") => {}
            result => result?,
        }
        let bluetooth = self.clone();
        thread::spawn(move || {
            thread::sleep(limit);
            // A newer search keeps its own limit.
            if bluetooth.discovery.load(Ordering::SeqCst) == search {
                let _ = bluetooth.call(&adapter, ADAPTER, "StopDiscovery", &());
            }
        });
        Ok(())
    }

    pub fn stop_discovery(&self) -> Result<(), Error> {
        self.discovery.fetch_add(1, Ordering::SeqCst);
        let adapter = self.adapter(&self.objects()?)?;
        self.call(&adapter, ADAPTER, "StopDiscovery", &())
    }

    /// Pairs, trusts and connects, blocking until the device is usable.
    pub fn setup(&self, address: &str, steps: &Sender<Step>) -> Result<(), Error> {
        let _one = self.pairing.try_lock().map_err(|_| Error::Busy)?;
        let cancels = self.cancels.load(Ordering::SeqCst);
        let cancelled = || self.cancels.load(Ordering::SeqCst) != cancels;
        let objects = self.objects()?;
        let (path, props) = self.find(&objects, address)?;
        let device = self.device(&objects, path, props);
        let path = OwnedObjectPath::try_from(path).map_err(zbus::Error::from)?;
        let result = self.finish_setup(&path, &device, steps, &cancelled);
        // What this run paired does not stay behind a cancel.
        if result.is_err() && !device.paired && cancelled() {
            let _ = self.remove(address);
        }
        result
    }

    fn finish_setup(
        &self,
        path: &OwnedObjectPath,
        device: &Device,
        steps: &Sender<Step>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), Error> {
        let address = &device.address;
        if !device.paired {
            self.pair(path, device.kind, steps)?;
        }
        let _ = steps.send(Step::Trusting);
        self.set(path, DEVICE, "Trusted", true.into())?;
        let _ = steps.send(Step::Connecting);
        let connected = || self.objects().map(|o| o.get(path, DEVICE).and_then(|d| prop(d, "Connected")).unwrap_or(false));
        if !connected()? {
            // A device that connected by itself meanwhile makes this call fail.
            if let Err(e) = self.call(path, DEVICE, "Connect", &())
                && !connected()?
            {
                return Err(match e {
                    Error::Bus(_) => Error::ConnectFailed,
                    e => e,
                });
            }
        }
        if cancelled() {
            return Err(Error::Refused);
        }
        // The kind is often only known once paired: the model comes with the connection.
        let objects = self.objects()?;
        let (_, props) = self.find(&objects, address)?;
        if kind(props).is_control() && !input::has_address(&self.sys, address) {
            let _ = steps.send(Step::WaitingInput);
            let deadline = Instant::now() + self.input_timeout;
            while !input::has_address(&self.sys, address) {
                if cancelled() {
                    return Err(Error::Refused);
                }
                if Instant::now() > deadline {
                    return Err(Error::NoInput);
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        let _ = steps.send(Step::Ready);
        Ok(())
    }

    /// Makes the running `setup` of this device fail.
    pub fn cancel_setup(&self, address: &str) -> Result<(), Error> {
        self.cancels.fetch_add(1, Ordering::SeqCst);
        let objects = self.objects()?;
        let (path, _) = self.find(&objects, address)?;
        self.call(path, DEVICE, "CancelPairing", &())
    }

    fn pair(&self, path: &OwnedObjectPath, kind: Kind, steps: &Sender<Step>) -> Result<(), Error> {
        let server = self.conn.object_server();
        server.at(AGENT_PATH, Agent { device: path.clone(), steps: steps.clone() })?;
        let agent = ObjectPath::from_static_str_unchecked(AGENT_PATH);
        let capability = if kind == Kind::Keyboard { "DisplayOnly" } else { "NoInputNoOutput" };
        let result = self.call("/org/bluez", AGENTS, "RegisterAgent", &(&agent, capability)).and_then(|()| {
            let _ = steps.send(Step::Pairing);
            let result = self.call(path, DEVICE, "Pair", &());
            if result.is_err() {
                let _ = self.call(path, DEVICE, "CancelPairing", &());
            }
            let _ = self.call("/org/bluez", AGENTS, "UnregisterAgent", &(&agent,));
            result
        });
        server.remove::<Agent, _>(AGENT_PATH)?;
        result
    }

    pub fn rename(&self, address: &str, name: &str) -> Result<(), Error> {
        let objects = self.objects()?;
        let (path, _) = self.find(&objects, address)?;
        self.set(path, DEVICE, "Alias", value(name).into())
    }

    /// `controls` are the ways to control the box that work now: Bluetooth addresses, or any other name.
    pub fn forget(&self, address: &str, controls: &[&str]) -> Result<(), Error> {
        if !controls.is_empty() && controls.iter().all(|c| *c == address) {
            return Err(Error::LastControl);
        }
        self.remove(address)
    }

    fn remove(&self, address: &str) -> Result<(), Error> {
        let objects = self.objects()?;
        let (path, _) = self.find(&objects, address)?;
        let adapter = self.adapter(&objects)?;
        let path = ObjectPath::try_from(path).map_err(zbus::Error::from)?;
        self.call(&adapter, ADAPTER, "RemoveDevice", &(path,))
    }
}

#[cfg(target_os = "linux")]
fn kind(props: &Props) -> Kind {
    let model = prop::<String>(props, "Modalias").and_then(|m| model(&m));
    let appearance = prop::<u16>(props, "Appearance").unwrap_or(0);
    let class = prop::<u32>(props, "Class").unwrap_or(0);
    let peripheral = (class >> 8) & 0x1f == 5;
    if model.is_some_and(remotes::is_known_remote) || (0x180..0x1c0).contains(&appearance) || (peripheral && (class >> 2) & 0xf == 3) {
        return Kind::Remote;
    }
    match prop::<String>(props, "Icon").unwrap_or_default().as_str() {
        "input-keyboard" => Kind::Keyboard,
        "input-gaming" => Kind::Gamepad,
        "audio-headset" | "audio-headphones" | "audio-card" => Kind::Headphones,
        _ => Kind::Other,
    }
}

/// `usb:v0171p043Ed0100` or `bluetooth:v…`.
#[cfg(target_os = "linux")]
fn model(modalias: &str) -> Option<DeviceId> {
    let (_, rest) = modalias.split_once(":v")?;
    let hex = |s: Option<&str>| u16::from_str_radix(s?, 16).ok();
    Some(DeviceId { vendor: hex(rest.get(0..4))?, product: hex(rest.get(5..9))? })
}

/// Answers BlueZ during one pairing, and only for that device.
#[cfg(target_os = "linux")]
struct Agent {
    device: OwnedObjectPath,
    steps: Sender<Step>,
}

#[cfg(target_os = "linux")]
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Rejected {
    Rejected,
}

#[cfg(target_os = "linux")]
impl Agent {
    fn check(&self, device: &ObjectPath<'_>) -> Result<(), Rejected> {
        if device.as_str() == self.device.as_str() { Ok(()) } else { Err(Rejected::Rejected) }
    }

    fn show(&self, device: &ObjectPath<'_>, passkey: String) {
        if self.check(device).is_ok() {
            let _ = self.steps.send(Step::ShowPasskey(passkey));
        }
    }
}

#[cfg(target_os = "linux")]
#[interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}

    fn cancel(&self) {}

    /// Devices older than Bluetooth 2.1: the usual fixed code.
    fn request_pin_code(&self, device: ObjectPath<'_>) -> Result<String, Rejected> {
        self.show(&device, "0000".into());
        self.check(&device).map(|()| "0000".into())
    }

    fn display_pin_code(&self, device: ObjectPath<'_>, pincode: String) {
        self.show(&device, pincode);
    }

    fn request_passkey(&self, _device: ObjectPath<'_>) -> Result<u32, Rejected> {
        Err(Rejected::Rejected)
    }

    fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, entered: u16) {
        // Called again on each digit typed.
        if entered == 0 {
            self.show(&device, format!("{passkey:06}"));
        }
    }

    fn request_confirmation(&self, device: ObjectPath<'_>, _passkey: u32) -> Result<(), Rejected> {
        self.check(&device)
    }

    fn request_authorization(&self, device: ObjectPath<'_>) -> Result<(), Rejected> {
        self.check(&device)
    }

    fn authorize_service(&self, device: ObjectPath<'_>, _uuid: String) -> Result<(), Rejected> {
        self.check(&device)
    }
}
