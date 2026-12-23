//! What BlueZ serves for us: the two characteristics, the advertisement and the pairing agent.

use std::collections::HashMap;
use std::mem;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use fliks_system::bus::{Objects, prop, value};
use zbus::blocking::Connection;
use zbus::interface;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue};

use crate::flow::Event;
use crate::protocol::{COMMAND_UUID, MAX_VALUE, SERVICE_UUID, STATE_UUID, is_complete};

const BLUEZ: &str = "org.bluez";
const APP: &str = "/org/fliks/setup";
const SERVICE: &str = "/org/fliks/setup/service0";
const COMMAND: &str = "/org/fliks/setup/service0/command";
const STATE: &str = "/org/fliks/setup/service0/state";
const ADVERTISEMENT: &str = "/org/fliks/advertisement";
const AGENT: &str = "/org/fliks/setup_agent";

/// The state to read, and when a paired phone last read it.
#[derive(Default)]
pub struct Shared {
    pub value: Vec<u8>,
    pub read_at: Option<Instant>,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Refused {
    Rejected,
    InvalidOffset,
    InvalidValueLength,
}

fn offset(options: &HashMap<String, OwnedValue>) -> usize {
    prop::<u16>(options, "offset").map_or(0, usize::from)
}

struct Service;

#[interface(name = "org.bluez.GattService1")]
impl Service {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        SERVICE_UUID
    }

    #[zbus(property)]
    fn primary(&self) -> bool {
        true
    }
}

#[derive(Default)]
struct Command {
    /// A long value arrives in pieces.
    buffer: Vec<u8>,
    events: Option<Sender<Event>>,
}

#[interface(name = "org.bluez.GattCharacteristic1")]
impl Command {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        COMMAND_UUID
    }

    #[zbus(property)]
    fn service(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(SERVICE)
    }

    /// `secure-*` asks for an authenticated LE Secure Connections link: BlueZ refuses the others itself.
    #[zbus(property)]
    fn flags(&self) -> Vec<&str> {
        vec!["secure-write"]
    }

    fn write_value(&mut self, value: Vec<u8>, options: HashMap<String, OwnedValue>) -> Result<(), Refused> {
        let offset = offset(&options);
        if offset == 0 {
            self.buffer.clear();
        }
        if offset != self.buffer.len() {
            return Err(Refused::InvalidOffset);
        }
        if offset + value.len() > MAX_VALUE {
            return Err(Refused::InvalidValueLength);
        }
        self.buffer.extend(value);
        if is_complete(&self.buffer)
            && let Some(events) = &self.events
        {
            let _ = events.send(Event::Write(mem::take(&mut self.buffer)));
        }
        Ok(())
    }
}

#[derive(Default)]
struct State {
    events: Option<Sender<Event>>,
    shared: Arc<Mutex<Shared>>,
    /// One value for all the pieces of a long read.
    snapshot: Vec<u8>,
}

#[interface(name = "org.bluez.GattCharacteristic1")]
impl State {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        STATE_UUID
    }

    #[zbus(property)]
    fn service(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(SERVICE)
    }

    #[zbus(property)]
    fn flags(&self) -> Vec<&str> {
        vec!["secure-read"]
    }

    fn read_value(&mut self, options: HashMap<String, OwnedValue>) -> Result<Vec<u8>, Refused> {
        let offset = offset(&options);
        if offset == 0 {
            let mut shared = lock(&self.shared);
            shared.read_at = Some(Instant::now());
            self.snapshot = shared.value.clone();
            let device = options.get("device").and_then(|d| d.downcast_ref::<ObjectPath>().ok());
            if let (Some(events), Some(device)) = (&self.events, device) {
                let _ = events.send(Event::Read(device.to_string()));
            }
        }
        self.snapshot.get(offset..).map(<[u8]>::to_vec).ok_or(Refused::InvalidOffset)
    }
}

struct Advertisement(String);

#[interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    fn release(&self) {}

    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "peripheral"
    }

    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<&str> {
        vec![SERVICE_UUID]
    }

    #[zbus(property)]
    fn local_name(&self) -> &str {
        &self.0
    }

    #[zbus(property)]
    fn discoverable(&self) -> bool {
        true
    }
}

/// Passkey entry only: anything a phone could accept without the code on screen is refused.
struct Agent(Sender<Event>);

#[interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}

    fn cancel(&self) {
        let _ = self.0.send(Event::PairingCancelled);
    }

    fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, entered: u16) {
        // Called again on each digit typed.
        if entered == 0 {
            let _ = self.0.send(Event::Pairing(device.to_string(), passkey));
        }
    }

    fn request_pin_code(&self, _device: ObjectPath<'_>) -> Result<String, Refused> {
        Err(Refused::Rejected)
    }

    fn request_passkey(&self, _device: ObjectPath<'_>) -> Result<u32, Refused> {
        Err(Refused::Rejected)
    }

    fn request_confirmation(&self, _device: ObjectPath<'_>, _passkey: u32) -> Result<(), Refused> {
        Err(Refused::Rejected)
    }

    fn request_authorization(&self, _device: ObjectPath<'_>) -> Result<(), Refused> {
        Err(Refused::Rejected)
    }

    fn authorize_service(&self, _device: ObjectPath<'_>, _uuid: String) -> Result<(), Refused> {
        Err(Refused::Rejected)
    }
}

/// The box on the air, until dropped.
pub struct OnAir {
    conn: Connection,
    adapter: OwnedObjectPath,
    pub name: String,
    /// As found, put back on the way out.
    pairable: Option<bool>,
}

impl OnAir {
    pub fn start(conn: Connection, product: &str, shared: Arc<Mutex<Shared>>, events: Sender<Event>) -> zbus::Result<Self> {
        let objects = Objects::load(&conn, BLUEZ, "/")?;
        let (adapter, props) = objects.all("org.bluez.Adapter1").into_iter().next().ok_or(zbus::Error::InterfaceNotFound)?;
        let address: String = prop(props, "Address").unwrap_or_default();
        let hex: String = address.chars().filter(char::is_ascii_hexdigit).collect();
        let name = format!("{product} {}", &hex[hex.len().saturating_sub(4)..]);
        let adapter = OwnedObjectPath::try_from(adapter)?;

        let server = conn.object_server();
        server.at(APP, zbus::fdo::ObjectManager)?;
        server.at(SERVICE, Service)?;
        server.at(COMMAND, Command { events: Some(events.clone()), ..Command::default() })?;
        server.at(STATE, State { events: Some(events.clone()), shared, ..State::default() })?;
        server.at(ADVERTISEMENT, Advertisement(name.clone()))?;
        server.at(AGENT, Agent(events))?;
        drop(server);

        // Dropped on any failure below, which undoes what was done.
        let pairable = prop::<bool>(props, "Pairable");
        let on_air = Self { conn, adapter, name, pairable };
        // The alias is what the phone's pairing dialog shows.
        on_air.set("Alias", value(on_air.name.as_str()))?;
        on_air.set("Powered", value(true))?;
        on_air.set("Pairable", value(true))?;
        let agent = ObjectPath::from_static_str_unchecked(AGENT);
        on_air.call("/org/bluez", "org.bluez.AgentManager1", "RegisterAgent", &(&agent, "DisplayOnly"))?;
        on_air.call("/org/bluez", "org.bluez.AgentManager1", "RequestDefaultAgent", &(&agent,))?;
        let none = HashMap::<&str, OwnedValue>::new();
        let application = ObjectPath::from_static_str_unchecked(APP);
        on_air.call(&on_air.adapter, "org.bluez.GattManager1", "RegisterApplication", &(&application, &none))?;
        let advertisement = ObjectPath::from_static_str_unchecked(ADVERTISEMENT);
        on_air.call(&on_air.adapter, "org.bluez.LEAdvertisingManager1", "RegisterAdvertisement", &(&advertisement, &none))?;
        Ok(on_air)
    }

    /// Bonded phones keep their access.
    pub fn refuse_pairing(&self) {
        let _ = self.set("Pairable", value(false));
    }

    fn set(&self, name: &str, to: OwnedValue) -> zbus::Result<()> {
        self.call(&self.adapter, "org.freedesktop.DBus.Properties", "Set", &("org.bluez.Adapter1", name, &*to))
    }

    fn call<B>(&self, path: &str, iface: &str, method: &str, body: &B) -> zbus::Result<()>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.conn.call_method(Some(BLUEZ), path, Some(iface), method, body)?;
        Ok(())
    }
}

impl Drop for OnAir {
    fn drop(&mut self) {
        let path = ObjectPath::from_static_str_unchecked;
        if let Some(was) = self.pairable {
            let _ = self.set("Pairable", value(was));
        }
        // What was never registered fails harmlessly.
        let _ = self.call(&self.adapter, "org.bluez.LEAdvertisingManager1", "UnregisterAdvertisement", &(path(ADVERTISEMENT),));
        let _ = self.call(&self.adapter, "org.bluez.GattManager1", "UnregisterApplication", &(path(APP),));
        let _ = self.call("/org/bluez", "org.bluez.AgentManager1", "UnregisterAgent", &(path(AGENT),));
        let server = self.conn.object_server();
        let _ = server.remove::<Agent, _>(AGENT);
        let _ = server.remove::<Advertisement, _>(ADVERTISEMENT);
        let _ = server.remove::<State, _>(STATE);
        let _ = server.remove::<Command, _>(COMMAND);
        let _ = server.remove::<Service, _>(SERVICE);
    }
}
