use std::collections::HashMap;
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use zbus::blocking::{Connection, MessageIterator, fdo::ObjectManagerProxy};
use zbus::zvariant::{OwnedValue, Value};
use zbus::{MatchRule, Message, message::Type};

pub type Props = HashMap<String, OwnedValue>;

/// One snapshot of everything a service exposes.
pub struct Objects(HashMap<String, HashMap<String, Props>>);

impl Objects {
    pub fn load(conn: &Connection, service: &'static str, root: &'static str) -> zbus::Result<Self> {
        let manager = ObjectManagerProxy::builder(conn)
            .destination(service)?
            .path(root)?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()?;
        let objects = manager.get_managed_objects()?;
        Ok(Self(
            objects
                .into_iter()
                .map(|(path, ifaces)| (path.to_string(), ifaces.into_iter().map(|(name, props)| (name.to_string(), props)).collect()))
                .collect(),
        ))
    }

    pub fn get(&self, path: &str, iface: &str) -> Option<&Props> {
        self.0.get(path)?.get(iface)
    }

    /// Paths having this interface, in a stable order.
    pub fn all<'a>(&'a self, iface: &'a str) -> Vec<(&'a str, &'a Props)> {
        let mut all: Vec<_> = self.0.iter().filter_map(|(path, i)| Some((path.as_str(), i.get(iface)?))).collect();
        all.sort_by_key(|(path, _)| *path);
        all
    }
}

pub fn prop<T: TryFrom<OwnedValue>>(props: &Props, name: &str) -> Option<T> {
    T::try_from(props.get(name)?.try_clone().ok()?).ok()
}

pub fn value<'a>(v: impl Into<Value<'a>>) -> OwnedValue {
    // Only file descriptors can fail to be owned.
    v.into().try_to_owned().expect("no file descriptor")
}

/// Every signal of a service; the thread ends on the first signal after the receiver is dropped.
pub fn signals<T: Send + 'static>(conn: &Connection, service: &str, told: fn(Message) -> T) -> zbus::Result<Receiver<T>> {
    let rule = MatchRule::builder().msg_type(Type::Signal).sender(service)?.build();
    let messages = MessageIterator::for_match_rule(rule, conn, Some(256))?;
    let (tx, rx) = channel();
    thread::spawn(move || {
        for message in messages.flatten() {
            if tx.send(told(message)).is_err() {
                break;
            }
        }
    });
    Ok(rx)
}

/// The D-Bus error name, never the message: it could quote what was sent.
pub fn error_name(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        zbus::Error::FDO(e) => zbus::DBusError::name(e.as_ref()).to_string(),
        zbus::Error::InputOutput(e) if e.kind() == std::io::ErrorKind::TimedOut => "timeout".into(),
        _ => "bus".into(),
    }
}
