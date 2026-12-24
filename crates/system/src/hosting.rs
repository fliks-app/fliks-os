//! The box's own Fliks server, asked of `fliks-storage` (`Server` and `SetServer`).

use zbus::blocking::{Connection, Proxy};

use crate::bus::{Props, error_name, prop};

/// Where the app finds it, like any other server.
pub const URL: &str = "http://127.0.0.1:4848";
pub const PORT: u16 = 4848;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own {
    /// Its file is on the box.
    pub installed: bool,
    pub on: bool,
    /// Asked of whoever creates the first account, so that only someone who sees the TV can.
    pub code: String,
}

/// Waits on the bus.
pub fn state() -> zbus::Result<Own> {
    let state: Props = proxy(&Connection::system()?)?.call("Server", &())?;
    Ok(Own {
        installed: prop(&state, "installed").unwrap_or(false),
        on: prop(&state, "on").unwrap_or(false),
        code: prop(&state, "code").unwrap_or_default(),
    })
}

/// Off keeps the library.
pub fn turn(on: bool) -> zbus::Result<()> {
    proxy(&Connection::system()?)?.call("SetServer", &on)
}

/// With its library. Waits until it has stopped.
pub fn delete() -> zbus::Result<()> {
    proxy(&Connection::system()?)?.call("DeleteServer", &())
}

fn proxy(bus: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(bus, "media.fliks.Storage", "/media/fliks/Storage", "media.fliks.Storage")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub name: String,
    pub label: String,
    pub size: u64,
    pub free: u64,
    pub mounted: bool,
    pub writable: bool,
}

/// A folder of a NAS or a computer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Share {
    pub name: String,
    pub host: String,
    pub mounted: bool,
    /// Why it is not there: `denied`, `not-found`, `unreachable`, `unsupported` or `failed`.
    pub problem: String,
}

/// What it takes to add one.
#[derive(Clone, Default, PartialEq)]
pub struct NewShare {
    pub host: String,
    pub path: String,
    pub user: String,
    pub password: String,
}

impl NewShare {
    /// Named after its last folder.
    pub fn name(&self) -> &str {
        self.path.trim_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Denied,
    NotFound,
    Unreachable,
    Unsupported,
    NameTaken,
    /// Still read or written.
    Busy,
    Failed,
}

impl From<zbus::Error> for Problem {
    fn from(error: zbus::Error) -> Self {
        let name = error_name(&error);
        match name.rsplit('.').next().unwrap_or_default() {
            "Denied" => Self::Denied,
            "NotFound" => Self::NotFound,
            "Unreachable" => Self::Unreachable,
            "Unsupported" => Self::Unsupported,
            "NameTaken" => Self::NameTaken,
            "Busy" => Self::Busy,
            _ => {
                eprintln!("storage: {name}");
                Self::Failed
            }
        }
    }
}

pub fn disks() -> Vec<Disk> {
    let disk = |d: Props| Disk {
        name: prop(&d, "name").unwrap_or_default(),
        label: prop(&d, "label").unwrap_or_default(),
        size: prop(&d, "size").unwrap_or(0),
        free: prop(&d, "free").unwrap_or(0),
        mounted: prop(&d, "mounted").unwrap_or(false),
        writable: prop(&d, "writable").unwrap_or(false),
    };
    call::<_, Vec<Props>>("Disks", &()).unwrap_or_default().into_iter().map(disk).collect()
}

pub fn shares() -> Vec<Share> {
    let share = |s: Props| Share {
        name: prop(&s, "name").unwrap_or_default(),
        host: prop(&s, "host").unwrap_or_default(),
        mounted: prop(&s, "mounted").unwrap_or(false),
        problem: prop(&s, "problem").unwrap_or_default(),
    };
    call::<_, Vec<Props>>("Shares", &()).unwrap_or_default().into_iter().map(share).collect()
}

pub fn eject(disk: &str) -> Result<(), Problem> {
    call("Eject", &disk)
}

pub fn set_writable(disk: &str, on: bool) -> Result<(), Problem> {
    call("SetWritable", &(disk, on))
}

/// Tried before it is kept. Waits on the network.
pub fn add_share(share: &NewShare) -> Result<(), Problem> {
    let NewShare { host, path, user, password } = share;
    call("AddShare", &(share.name(), "smb", host, path, user, password, false))
}

pub fn remove_share(name: &str) -> Result<(), Problem> {
    call("RemoveShare", &name)
}

fn call<A, R>(method: &str, args: &A) -> Result<R, Problem>
where
    A: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    Ok(proxy(&Connection::system()?)?.call(method, args)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_named_after_its_folder() {
        let name = |path: &str| NewShare { path: path.into(), ..NewShare::default() }.name().to_string();
        assert_eq!(name("Films"), "Films");
        assert_eq!(name("/volume1/Films/"), "Films");
        assert_eq!(name("Vidéos\\Séries"), "Séries");
    }
}
