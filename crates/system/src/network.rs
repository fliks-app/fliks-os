//! Ethernet and Wi-Fi through NetworkManager, which alone keeps the passwords.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use zbus::blocking::{Connection, connection::Builder};
#[cfg(target_os = "linux")]
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

#[cfg(target_os = "linux")]
use crate::bus::{self, Objects, Props, prop, value};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const WIFI_TYPE: &str = "802-11-wireless";
const ETHERNET_TYPE: &str = "802-3-ethernet";
const TO_DISK: u32 = 1;
const ACTIVATED: u32 = 100;
const FAILED: u32 = 120;

#[cfg(target_os = "linux")]
type Settings = HashMap<String, Props>;

/// One activation at a time in the process: a second one would take the first one's signals.
#[cfg(target_os = "linux")]
static ATTEMPT: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Ethernet,
    Wifi,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ip {
    pub addresses: Vec<(Ipv4Addr, u8)>,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ethernet {
    pub plugged: bool,
    pub connected: bool,
    pub ip: Ip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wifi {
    pub enabled: bool,
    pub connected: Option<Connected>,
    pub ip: Ip,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connected {
    pub ssid: Vec<u8>,
    pub signal: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub ethernet: Option<Ethernet>,
    pub wifi: Option<Wifi>,
    /// The link carrying the traffic: Ethernet whenever it is connected.
    pub active: Option<Link>,
}

impl State {
    /// Where the other devices of the home find the box.
    pub fn address(&self) -> Option<Ipv4Addr> {
        let ip = match self.active? {
            Link::Ethernet => &self.ethernet.as_ref()?.ip,
            Link::Wifi => &self.wifi.as_ref()?.ip,
        };
        Some(ip.addresses.first()?.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wpa2,
    Wpa3,
    /// WEP, enterprise and the like.
    Unsupported,
}

impl Security {
    fn from_flags(flags: u32, wpa: u32, rsn: u32) -> Self {
        let keys = wpa | rsn;
        if keys & 0x100 != 0 {
            Self::Wpa2
        } else if keys & 0x400 != 0 {
            Self::Wpa3
        } else if keys & (0x200 | 0x800 | 0x2000) == 0 && (keys & 0x1000 != 0 || (flags & 1 == 0 && keys == 0)) {
            Self::Open
        } else {
            Self::Unsupported
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nearby {
    pub ssid: Vec<u8>,
    pub signal: u8,
    pub security: Security,
    pub known: bool,
    pub connected: bool,
    /// Saved and not in range: listed so that it can be forgotten.
    pub away: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    Auto,
    Manual { address: Ipv4Addr, prefix: u8, gateway: Ipv4Addr, dns: Vec<Ipv4Addr> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    WrongPassword,
    NotFound,
    NoAddress,
    Timeout,
    Refused,
    Unsupported,
    Cancelled,
    /// No NetworkManager, or no such network device.
    Unavailable,
    /// Saving a new password for the network in use would cut it.
    InUse,
    /// Anything else, as the D-Bus error name.
    Bus(String),
}

#[cfg(target_os = "linux")]
impl From<zbus::Error> for Error {
    fn from(error: zbus::Error) -> Self {
        let name = bus::error_name(&error);
        match name.rsplit('.').next().unwrap_or_default() {
            "ServiceUnknown" | "NameHasNoOwner" => Self::Unavailable,
            "PermissionDenied" | "AccessDenied" | "NotAuthorized" => Self::Refused,
            "timeout" => Self::Timeout,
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

/// Why NetworkManager gave up, from its device state reason.
fn failure(reason: u32, has_password: bool) -> Error {
    match reason {
        7 if has_password => Error::WrongPassword,
        5 | 6 | 15..=17 => Error::NoAddress,
        11 => Error::Timeout,
        53 => Error::NotFound,
        _ => Error::Refused,
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct Network {
    conn: Connection,
    /// How long a connection attempt may take.
    pub timeout: Duration,
    cancels: Arc<AtomicU64>,
}

#[cfg(target_os = "linux")]
impl Network {
    pub fn system() -> Result<Self, Error> {
        Ok(Self::new(Builder::system()?.method_timeout(Duration::from_secs(30)).build()?))
    }

    pub fn new(conn: Connection) -> Self {
        Self { conn, timeout: Duration::from_secs(60), cancels: Arc::default() }
    }

    /// Ends the attempts in progress: they fail and restore the previous connection.
    pub fn cancel(&self) {
        self.cancels.fetch_add(1, Ordering::SeqCst);
    }

    fn objects(&self) -> Result<Objects, Error> {
        Ok(Objects::load(&self.conn, NM, "/org/freedesktop")?)
    }

    fn call<B, R>(&self, path: &str, iface: &str, method: &str, body: &B) -> Result<R, Error>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        Ok(self.conn.call_method(Some(NM), path, Some(iface), method, body)?.body().deserialize()?)
    }

    pub fn state(&self) -> Result<State, Error> {
        let objects = self.objects()?;
        let ethernet = device(&objects, Link::Ethernet).map(|(path, props)| {
            let connected = prop::<u32>(props, "State") == Some(ACTIVATED);
            let plugged = objects.get(path, WIRED).and_then(|w| prop(w, "Carrier")).unwrap_or(false);
            Ethernet { plugged, connected, ip: ip(&objects, props) }
        });
        let wifi = device(&objects, Link::Wifi).map(|(path, props)| {
            let connected = (prop::<u32>(props, "State") == Some(ACTIVATED))
                .then(|| {
                    let ap = objects.get(path, WIRELESS).and_then(|w| object(w, "ActiveAccessPoint"))?;
                    let ap = objects.get(&ap, AP)?;
                    Some(Connected { ssid: bytes(ap, "Ssid"), signal: prop(ap, "Strength").unwrap_or(0) })
                })
                .flatten();
            let enabled = objects.get(NM_PATH, NM).and_then(|nm| prop(nm, "WirelessEnabled")).unwrap_or(false);
            Wifi { enabled, connected, ip: ip(&objects, props) }
        });
        let active = if ethernet.as_ref().is_some_and(|e| e.connected) {
            Some(Link::Ethernet)
        } else {
            wifi.as_ref().and_then(|w| w.connected.as_ref()).map(|_| Link::Wifi)
        };
        Ok(State { ethernet, wifi, active })
    }

    /// Asks for a fresh scan; the results show up in `nearby`.
    pub fn scan(&self) -> Result<(), Error> {
        let objects = self.objects()?;
        let (path, _) = device(&objects, Link::Wifi).ok_or(Error::Unavailable)?;
        self.call(path, WIRELESS, "RequestScan", &HashMap::<&str, OwnedValue>::new())
    }

    /// Networks in range, one per name, strongest first.
    pub fn nearby(&self) -> Result<Vec<Nearby>, Error> {
        let objects = self.objects()?;
        let (path, _) = device(&objects, Link::Wifi).ok_or(Error::Unavailable)?;
        let wireless = objects.get(path, WIRELESS).ok_or(Error::Unavailable)?;
        let current = object(wireless, "ActiveAccessPoint").and_then(|p| Some(bytes(objects.get(&p, AP)?, "Ssid")));
        let saved: Vec<_> = self.profiles()?.into_iter().filter_map(|(_, s)| Some((wifi_ssid(&s)?, s))).collect();
        let mut found = HashMap::<Vec<u8>, Nearby>::new();
        for (_, ap) in access_points(&objects, wireless) {
            let ssid = bytes(ap, "Ssid");
            let signal = prop(ap, "Strength").unwrap_or(0);
            if ssid.is_empty() || found.get(&ssid).is_some_and(|n| n.signal >= signal) {
                continue;
            }
            let nearby = Nearby {
                security: security(ap),
                known: saved.iter().any(|(s, _)| *s == ssid),
                connected: current.as_ref() == Some(&ssid),
                away: false,
                ssid: ssid.clone(),
                signal,
            };
            found.insert(ssid, nearby);
        }
        for (ssid, settings) in saved {
            let security = if settings.contains_key("802-11-wireless-security") { Security::Wpa2 } else { Security::Open };
            let away = Nearby { ssid: ssid.clone(), signal: 0, security, known: true, connected: false, away: true };
            found.entry(ssid).or_insert(away);
        }
        let mut list: Vec<_> = found.into_values().collect();
        list.sort_by(|a, b| a.away.cmp(&b.away).then(b.signal.cmp(&a.signal)).then_with(|| a.ssid.cmp(&b.ssid)));
        Ok(list)
    }

    /// Joins a network. Without a password, a known network uses its saved one.
    /// Blocks until connected or failed; a failure brings the previous connection back.
    pub fn join(&self, ssid: &[u8], security: Security, password: Option<&str>, hidden: bool) -> Result<(), Error> {
        if security == Security::Unsupported {
            return Err(Error::Unsupported);
        }
        let cancels = self.cancels.load(Ordering::SeqCst);
        let _one = ATTEMPT.lock().unwrap_or_else(PoisonError::into_inner);
        if self.cancels.load(Ordering::SeqCst) != cancels {
            return Err(Error::Cancelled);
        }

        let mut objects = self.objects()?;
        let device_path = device(&objects, Link::Wifi).ok_or(Error::Unavailable)?.0.to_string();
        if hidden && access_point(&objects, &device_path, ssid).is_none() {
            objects = self.probe(&device_path, ssid)?;
        }
        let ap = access_point(&objects, &device_path, ssid);
        if ap.is_none() && !hidden {
            return Err(Error::NotFound);
        }
        // A hidden network that answered says what it takes.
        let security = match &ap {
            Some((_, found)) if hidden => *found,
            _ => security,
        };
        check_password(security, password)?;
        let ap = ap.map_or_else(|| "/".into(), |(path, _)| path);
        let device_props = objects.get(&device_path, DEVICE).ok_or(Error::Unavailable)?;
        let previous = active_profile(&objects, device_props);
        let known: Vec<_> = self.profiles()?.into_iter().filter(|(_, s)| wifi_ssid(s).as_deref() == Some(ssid)).collect();

        let device = object_path(&device_path)?;
        let ap = object_path(&ap)?;
        let mut active = None;
        let result = match known.first() {
            // A saved password that no longer works has to be told apart, to be asked again.
            Some((profile, _)) if password.is_none() => self.attempt(&device_path, security != Security::Open, cancels, || {
                let path: OwnedObjectPath = self.call(NM_PATH, NM, "ActivateConnection", &(object_path(profile)?, &device, &ap))?;
                active = Some(path.clone());
                Ok(path)
            }),
            _ => {
                if security != Security::Open && password.is_none() {
                    return Err(Error::WrongPassword);
                }
                // A fixed address set on the old profile survives a password change.
                let ipv4 = known.first().and_then(|(_, s)| s.get("ipv4"));
                let settings = wifi_settings(ssid, security, password, hidden, ipv4)?;
                // Volatile: NetworkManager drops it by itself unless it is saved below.
                let options = HashMap::from([("persist", value("volatile"))]);
                let mut created = None;
                let result = self.attempt(&device_path, password.is_some(), cancels, || {
                    let (profile, path, _): (OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>) =
                        self.call(NM_PATH, NM, "AddAndActivateConnection2", &(&settings, &device, &ap, &options))?;
                    created = Some(profile);
                    Ok(path)
                });
                let result = result.and_then(|()| created.as_ref().map_or(Ok(()), |p| self.save(p, &Settings::new())));
                match (&result, &created) {
                    (Ok(()), _) => known.iter().for_each(|(old, _)| self.delete(old)),
                    (Err(_), Some(profile)) => self.delete(profile),
                    _ => {}
                }
                result
            }
        };
        if result.is_err() {
            match previous {
                // Waited for, so that the next attempt cannot take its signals for its own. The first error is the one reported.
                Some(previous) => {
                    let _ = self.attempt(&device_path, false, self.cancels.load(Ordering::SeqCst), || {
                        let none = object_path("/")?;
                        self.call(NM_PATH, NM, "ActivateConnection", &(object_path(&previous)?, &device, none))
                    });
                }
                // Nothing to replace it with: a saved profile would go on connecting.
                None => {
                    if let Some(active) = active {
                        let _ = self.call::<_, ()>(NM_PATH, NM, "DeactivateConnection", &(active,));
                    }
                }
            }
        }
        result
    }

    /// Saves a network without trying it, hidden or out of range: NetworkManager joins it by itself when it appears.
    /// The network in use is left as it is.
    pub fn add(&self, ssid: &[u8], password: Option<&str>) -> Result<(), Error> {
        let _one = ATTEMPT.lock().unwrap_or_else(PoisonError::into_inner);
        let objects = self.objects()?;
        let (device_path, device_props) = device(&objects, Link::Wifi).ok_or(Error::Unavailable)?;
        // One that is in range says what it takes.
        let security = access_point(&objects, device_path, ssid)
            .map_or(if password.is_some() { Security::Wpa2 } else { Security::Open }, |(_, found)| found);
        if security != Security::Open && password.is_none() {
            return Err(Error::WrongPassword);
        }
        check_password(security, password)?;
        let in_use = active_profile(&objects, device_props);
        let known: Vec<_> = self.profiles()?.into_iter().filter(|(_, s)| wifi_ssid(s).as_deref() == Some(ssid)).collect();
        if known.iter().any(|(path, _)| Some(path) == in_use.as_ref()) {
            return Err(Error::InUse);
        }
        let ipv4 = known.first().and_then(|(_, s)| s.get("ipv4"));
        let settings = wifi_settings(ssid, security, password, true, ipv4)?;
        let _: OwnedObjectPath = self.call("/org/freedesktop/NetworkManager/Settings", SETTINGS, "AddConnection", &(settings,))?;
        known.iter().for_each(|(old, _)| self.delete(old));
        Ok(())
    }

    /// Asks a hidden network to show itself, and waits a little for it.
    fn probe(&self, device: &str, ssid: &[u8]) -> Result<Objects, Error> {
        let options = HashMap::from([("ssids", value(vec![ssid.to_vec()]))]);
        // Refused while a scan is already running.
        let _ = self.call::<_, ()>(device, WIRELESS, "RequestScan", &options);
        let deadline = Instant::now() + self.timeout.min(Duration::from_secs(5));
        loop {
            let objects = self.objects()?;
            if access_point(&objects, device, ssid).is_some() || Instant::now() >= deadline {
                return Ok(objects);
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    /// Deletes every saved profile of this network.
    pub fn forget(&self, ssid: &[u8]) -> Result<(), Error> {
        let mut found = false;
        for (path, settings) in self.profiles()? {
            if wifi_ssid(&settings).as_deref() == Some(ssid) {
                self.call::<_, ()>(&path, PROFILE, "Delete", &())?;
                found = true;
            }
        }
        if found { Ok(()) } else { Err(Error::NotFound) }
    }

    /// Whether the connection of this link has a fixed address.
    pub fn is_fixed(&self, link: Link) -> Result<bool, Error> {
        let objects = self.objects()?;
        let (_, device) = device(&objects, link).ok_or(Error::Unavailable)?;
        let Some(profile) = active_profile(&objects, device) else { return Ok(false) };
        let settings = self.settings(&profile)?;
        Ok(settings.get("ipv4").and_then(|s| prop::<String>(s, "method")).as_deref() == Some("manual"))
    }

    /// Automatic or fixed address for a link; a failure restores the previous settings.
    pub fn set_address(&self, link: Link, address: &Address) -> Result<(), Error> {
        let cancels = self.cancels.load(Ordering::SeqCst);
        let _one = ATTEMPT.lock().unwrap_or_else(PoisonError::into_inner);
        if self.cancels.load(Ordering::SeqCst) != cancels {
            return Err(Error::Cancelled);
        }
        let objects = self.objects()?;
        let (device_path, device_props) = device(&objects, link).ok_or(Error::Unavailable)?;
        let active = active_profile(&objects, device_props);
        let kind = match link {
            Link::Ethernet => ETHERNET_TYPE,
            Link::Wifi => WIFI_TYPE,
        };
        let (profile, old) = self
            .profiles()?
            .into_iter()
            .find(|(path, s)| match &active {
                Some(active) => path == active,
                // Unplugged cable: its saved profile can still be edited.
                None => link == Link::Ethernet && s.get("connection").and_then(|c| prop::<String>(c, "type")).as_deref() == Some(kind),
            })
            .ok_or(Error::NotFound)?;
        let profile_path = OwnedObjectPath::try_from(profile.as_str()).map_err(zbus::Error::from)?;
        let mut new = self.settings(&profile)?;
        new.insert("ipv4".into(), ipv4_settings(address)?);
        // Secrets are absent from both: NetworkManager keeps the saved ones then.
        self.save(&profile_path, &new)?;
        if active.is_none() {
            return Ok(());
        }
        let device = object_path(device_path)?;
        let activate = || {
            let none = object_path("/")?;
            self.call(NM_PATH, NM, "ActivateConnection", &(object_path(&profile)?, &device, none))
        };
        let result = self.attempt(device_path, false, cancels, activate);
        if result.is_err() {
            self.save(&profile_path, &old)?;
            let _ = self.attempt(device_path, false, self.cancels.load(Ordering::SeqCst), activate);
        }
        result
    }

    /// The active connection a device is on.
    fn current(&self, device: &str) -> Option<String> {
        object(self.objects().ok()?.get(device, DEVICE)?, "ActiveConnection")
    }

    /// Runs `start`, which gives the connection it activates, then waits for that one to succeed or fail.
    /// `cancels` is the count when the caller was asked: an earlier cancel is not lost.
    fn attempt(
        &self,
        device: &str,
        has_password: bool,
        cancels: u64,
        start: impl FnOnce() -> Result<OwnedObjectPath, Error>,
    ) -> Result<(), Error> {
        let signals = bus::signals(&self.conn, NM, std::convert::identity)?;
        let ours = start()?;
        let deadline = Instant::now() + self.timeout;
        loop {
            if self.cancels.load(Ordering::SeqCst) != cancels {
                return Err(Error::Cancelled);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let message = match signals.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
                Err(RecvTimeoutError::Timeout) => return Err(Error::Timeout),
                Err(RecvTimeoutError::Disconnected) => return Err(Error::Unavailable),
            };
            let header = message.header();
            if header.path().map(|p| p.as_str()) != Some(device)
                || header.interface().map(|i| i.as_str()) != Some(DEVICE)
                || header.member().map(|m| m.as_str()) != Some("StateChanged")
            {
                continue;
            }
            match message.body().deserialize::<(u32, u32, u32)>() {
                Ok((ACTIVATED, ..)) if self.current(device).as_deref() == Some(ours.as_str()) => return Ok(()),
                // NetworkManager may already have dropped a failed one.
                Ok((FAILED, _, reason)) if self.current(device).is_none_or(|c| c == ours.as_str()) => {
                    return Err(failure(reason, has_password));
                }
                _ => {}
            }
        }
    }

    fn settings(&self, profile: &str) -> Result<Settings, Error> {
        self.call(profile, PROFILE, "GetSettings", &())
    }

    fn profiles(&self) -> Result<Vec<(String, Settings)>, Error> {
        let paths: Vec<OwnedObjectPath> = self.call("/org/freedesktop/NetworkManager/Settings", SETTINGS, "ListConnections", &())?;
        // A profile deleted meanwhile is simply left out.
        Ok(paths.iter().filter_map(|p| Some((p.to_string(), self.settings(p).ok()?))).collect())
    }

    /// Writes to disk; empty settings keep the current ones.
    fn save(&self, profile: &OwnedObjectPath, settings: &Settings) -> Result<(), Error> {
        let args = HashMap::<&str, OwnedValue>::new();
        let _: HashMap<String, OwnedValue> = self.call(profile, PROFILE, "Update2", &(settings, TO_DISK, args))?;
        Ok(())
    }

    fn delete(&self, profile: &str) {
        // A volatile profile may already be gone.
        let _ = self.call::<_, ()>(profile, PROFILE, "Delete", &());
    }
}

#[cfg(target_os = "linux")]
fn object_path(path: &str) -> Result<ObjectPath<'_>, Error> {
    Ok(ObjectPath::try_from(path).map_err(zbus::Error::from)?)
}

/// The device of this kind in use, else the first with a cable.
#[cfg(target_os = "linux")]
fn device(objects: &Objects, link: Link) -> Option<(&str, &Props)> {
    let kind = match link {
        Link::Ethernet => 1,
        Link::Wifi => 2,
    };
    objects
        .all(DEVICE)
        .into_iter()
        .filter(|(_, d)| prop::<u32>(d, "DeviceType") == Some(kind) && prop(d, "Managed").unwrap_or(true))
        .min_by_key(|(path, d)| {
            let plugged: bool = objects.get(path, WIRED).and_then(|w| prop(w, "Carrier")).unwrap_or(false);
            (prop::<u32>(d, "State") != Some(ACTIVATED), !plugged)
        })
}

#[cfg(target_os = "linux")]
fn object(props: &Props, name: &str) -> Option<String> {
    let path: OwnedObjectPath = prop(props, name)?;
    (path.as_str() != "/").then(|| path.to_string())
}

#[cfg(target_os = "linux")]
fn bytes(props: &Props, name: &str) -> Vec<u8> {
    prop(props, name).unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn access_points<'a>(objects: &'a Objects, wireless: &Props) -> Vec<(String, &'a Props)> {
    let paths: Vec<OwnedObjectPath> = prop(wireless, "AccessPoints").unwrap_or_default();
    paths.iter().filter_map(|p| Some((p.to_string(), objects.get(p, AP)?))).collect()
}

/// The strongest access point of this name, with what it takes.
#[cfg(target_os = "linux")]
fn access_point(objects: &Objects, device: &str, ssid: &[u8]) -> Option<(String, Security)> {
    let wireless = objects.get(device, WIRELESS)?;
    let (path, ap) = access_points(objects, wireless)
        .into_iter()
        .filter(|(_, ap)| bytes(ap, "Ssid") == ssid)
        .max_by_key(|(_, ap)| prop::<u8>(ap, "Strength"))?;
    Some((path, security(ap)))
}

#[cfg(target_os = "linux")]
fn security(ap: &Props) -> Security {
    let flag = |name| prop::<u32>(ap, name).unwrap_or(0);
    Security::from_flags(flag("Flags"), flag("WpaFlags"), flag("RsnFlags"))
}

#[cfg(target_os = "linux")]
fn active_profile(objects: &Objects, device: &Props) -> Option<String> {
    object(objects.get(&object(device, "ActiveConnection")?, ACTIVE)?, "Connection")
}

#[cfg(target_os = "linux")]
fn ip(objects: &Objects, device: &Props) -> Ip {
    let Some(config) = object(device, "Ip4Config").and_then(|p| objects.get(&p, IP4)) else { return Ip::default() };
    let list = |name| prop::<Vec<HashMap<String, OwnedValue>>>(config, name).unwrap_or_default();
    let address = |entry: &Props| prop::<String>(entry, "address")?.parse().ok();
    Ip {
        addresses: list("AddressData").iter().filter_map(|e| Some((address(e)?, prop::<u32>(e, "prefix")? as u8))).collect(),
        gateway: prop::<String>(config, "Gateway").and_then(|g| g.parse().ok()),
        dns: list("NameserverData").iter().filter_map(address).collect(),
    }
}

/// The name of a saved Wi-Fi network; hotspots of our own do not count.
#[cfg(target_os = "linux")]
fn wifi_ssid(settings: &Settings) -> Option<Vec<u8>> {
    let wifi = settings.get(WIFI_TYPE)?;
    (prop::<String>(wifi, "mode").as_deref() != Some("ap")).then(|| bytes(wifi, "ssid"))
}

fn check_password(security: Security, password: Option<&str>) -> Result<(), Error> {
    let valid = match (security, password) {
        (Security::Unsupported, _) => return Err(Error::Unsupported),
        (Security::Wpa2, Some(p)) => (8..=63).contains(&p.len()) || (p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit())),
        (Security::Wpa3, Some(p)) => !p.is_empty(),
        _ => true,
    };
    valid.then_some(()).ok_or(Error::WrongPassword)
}

#[cfg(target_os = "linux")]
fn wifi_settings(ssid: &[u8], security: Security, password: Option<&str>, hidden: bool, ipv4: Option<&Props>) -> Result<Settings, Error> {
    let group = |entries: Vec<(&str, OwnedValue)>| entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Props>();
    let ipv4 = match ipv4 {
        Some(old) => old.iter().map(|(k, v)| Ok((k.clone(), v.try_clone()?))).collect::<Result<_, zbus::zvariant::Error>>(),
        None => Ok(group(vec![("method", value("auto"))])),
    }
    .map_err(zbus::Error::from)?;
    let mut settings = Settings::from([
        ("connection".into(), group(vec![("id", value(String::from_utf8_lossy(ssid).into_owned())), ("type", value(WIFI_TYPE))])),
        (WIFI_TYPE.into(), group(vec![("ssid", value(ssid.to_vec())), ("mode", value("infrastructure")), ("hidden", value(hidden))])),
        ("ipv4".into(), ipv4),
        ("ipv6".into(), group(vec![("method", value("auto"))])),
    ]);
    if security != Security::Open {
        let key = if security == Security::Wpa3 { "sae" } else { "wpa-psk" };
        let psk = password.unwrap_or_default();
        settings.insert("802-11-wireless-security".into(), group(vec![("key-mgmt", value(key)), ("psk", value(psk))]));
    }
    Ok(settings)
}

#[cfg(target_os = "linux")]
fn ipv4_settings(address: &Address) -> Result<Props, Error> {
    let mut ipv4 = Props::new();
    let Address::Manual { address, prefix, gateway, dns } = address else {
        ipv4.insert("method".into(), value("auto"));
        return Ok(ipv4);
    };
    if !(1..=32).contains(prefix) {
        return Err(Error::Unsupported);
    }
    let data = vec![HashMap::from([("address", value(address.to_string())), ("prefix", value(u32::from(*prefix)))])];
    // NetworkManager takes DNS servers as integers in network byte order.
    let dns: Vec<u32> = dns.iter().map(|d| u32::from_ne_bytes(d.octets())).collect();
    ipv4.insert("method".into(), value("manual"));
    ipv4.insert("address-data".into(), value(data));
    ipv4.insert("gateway".into(), value(gateway.to_string()));
    ipv4.insert("dns".into(), value(dns));
    Ok(ipv4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_from_access_point_flags() {
        let of = |flags, wpa, rsn| Security::from_flags(flags, wpa, rsn);
        assert_eq!(of(0, 0, 0), Security::Open);
        assert_eq!(of(1, 0, 0x188), Security::Wpa2);
        assert_eq!(of(1, 0x108, 0), Security::Wpa2);
        assert_eq!(of(1, 0, 0x588), Security::Wpa2);
        assert_eq!(of(1, 0, 0x488), Security::Wpa3);
        assert_eq!(of(0, 0, 0x1000), Security::Open);
        assert_eq!(of(1, 0, 0x288), Security::Unsupported);
        assert_eq!(of(1, 0, 0), Security::Unsupported);
    }
}
