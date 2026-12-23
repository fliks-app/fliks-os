//! A private bus: nothing here ever reaches the system's services.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use zbus::blocking::{Connection, connection::Builder};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

pub type Props = HashMap<String, OwnedValue>;
pub type Managed = HashMap<OwnedObjectPath, HashMap<String, Props>>;

pub struct Bus {
    daemon: Child,
    pub address: String,
}

impl Bus {
    pub fn start() -> Self {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Self { daemon, address: address.trim().to_string() }
    }

    /// Serve objects and take names here, so that no call can arrive before they are ready.
    pub fn builder(&self) -> Builder<'static> {
        Builder::address(self.address.as_str()).unwrap().method_timeout(Duration::from_secs(10))
    }

    pub fn connect(&self) -> Connection {
        self.builder().build().unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

pub fn path(p: &str) -> OwnedObjectPath {
    p.to_string().try_into().unwrap()
}

pub fn v<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    value.into().try_to_owned().unwrap()
}

pub fn props<const N: usize>(entries: [(&str, OwnedValue); N]) -> Props {
    entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

pub fn object<const N: usize>(all: &mut Managed, at: &str, ifaces: [(&str, Props); N]) {
    all.insert(path(at), ifaces.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
}
