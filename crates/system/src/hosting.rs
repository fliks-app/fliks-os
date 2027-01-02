//! The box's own Fliks server, asked of `fliks-storage` (`Server` and `SetServer`).

use serde::Deserialize;
#[cfg(target_os = "linux")]
use zbus::blocking::{Connection, Proxy};

#[cfg(target_os = "linux")]
use crate::bus::{Props, error_name, prop};
use crate::updates::{Reason, State, Updates};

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
    /// Where its start is at.
    pub step: Step,
}

/// Only a first start has the first two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    Creating,
    Writing,
    #[default]
    Starting,
}

/// Waits on the bus.
#[cfg(target_os = "linux")]
pub fn state() -> zbus::Result<Own> {
    let state: Props = proxy(&Connection::system()?)?.call("Server", &())?;
    Ok(Own {
        installed: prop(&state, "installed").unwrap_or(false),
        on: prop(&state, "on").unwrap_or(false),
        code: prop(&state, "code").unwrap_or_default(),
        step: match prop::<String>(&state, "step").as_deref() {
            Some("creating") => Step::Creating,
            Some("writing") => Step::Writing,
            _ => Step::Starting,
        },
    })
}

/// Off keeps the library.
#[cfg(target_os = "linux")]
pub fn turn(on: bool) -> zbus::Result<()> {
    proxy(&Connection::system()?)?.call("SetServer", &on)
}

/// With its library. Waits until it has stopped.
#[cfg(target_os = "linux")]
pub fn delete() -> zbus::Result<()> {
    proxy(&Connection::system()?)?.call("DeleteServer", &())
}

#[cfg(target_os = "linux")]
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
    /// Empty, `format`, `encrypted` or `damaged`.
    pub problem: String,
}

/// A folder of a NAS or a computer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Share {
    pub name: String,
    pub host: String,
    /// Where it is on that machine.
    pub path: String,
    pub mounted: bool,
    /// Why it is not there: `denied`, `not-found`, `unreachable`, `other-device`, `unsupported` or `failed`.
    pub problem: String,
}

/// What it takes to add one.
#[derive(Clone, Default, PartialEq)]
pub struct NewShare {
    pub host: String,
    pub path: String,
    pub user: String,
    pub password: String,
    /// SMB when false.
    pub nfs: bool,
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
pub fn disks() -> Vec<Disk> {
    let disk = |d: Props| Disk {
        name: prop(&d, "name").unwrap_or_default(),
        label: prop(&d, "label").unwrap_or_default(),
        size: prop(&d, "size").unwrap_or(0),
        free: prop(&d, "free").unwrap_or(0),
        mounted: prop(&d, "mounted").unwrap_or(false),
        writable: prop(&d, "writable").unwrap_or(false),
        problem: prop(&d, "problem").unwrap_or_default(),
    };
    call::<_, Vec<Props>>("Disks", &()).unwrap_or_default().into_iter().map(disk).collect()
}

#[cfg(target_os = "linux")]
pub fn shares() -> Vec<Share> {
    let share = |s: Props| Share {
        name: prop(&s, "name").unwrap_or_default(),
        host: prop(&s, "host").unwrap_or_default(),
        path: prop(&s, "path").unwrap_or_default(),
        mounted: prop(&s, "mounted").unwrap_or(false),
        problem: prop(&s, "problem").unwrap_or_default(),
    };
    call::<_, Vec<Props>>("Shares", &()).unwrap_or_default().into_iter().map(share).collect()
}

#[cfg(target_os = "linux")]
pub fn eject(disk: &str) -> Result<(), Problem> {
    call("Eject", &disk)
}

#[cfg(target_os = "linux")]
pub fn set_writable(disk: &str, on: bool) -> Result<(), Problem> {
    call("SetWritable", &(disk, on))
}

/// Tried before it is kept. Waits on the network.
#[cfg(target_os = "linux")]
pub fn add_share(share: &NewShare) -> Result<(), Problem> {
    let NewShare { host, path, user, password, nfs } = share;
    let kind = if *nfs { "nfs" } else { "smb" };
    call("AddShare", &(share.name(), kind, host, path, user, password, false))
}

/// Takes the machine that now answers at this folder's address. Waits on the network.
#[cfg(target_os = "linux")]
pub fn accept_share(name: &str) -> Result<(), Problem> {
    call("AcceptShare", &name)
}

#[cfg(target_os = "linux")]
pub fn remove_share(name: &str) -> Result<(), Problem> {
    call("RemoveShare", &name)
}

/// A machine of the home network that shares folders.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Machine {
    pub address: String,
    pub name: String,
    /// `nas`, `computer` or `unknown`.
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Folder {
    /// `smb` or `nfs`.
    pub kind: String,
    pub path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Found {
    Machines(Vec<Machine>),
    Folders(Vec<Folder>),
    Problem(String),
}

/// `fliks-find` reads what the network says, apart from the app.
fn find(question: serde_json::Value) -> Result<Found, Problem> {
    let ask = || -> std::io::Result<Found> { Ok(serde_json::from_value(fliks_files::ask_find(&question)?)?) };
    match ask() {
        Ok(Found::Problem(problem)) => Err(match problem.as_str() {
            "denied" => Problem::Denied,
            "unreachable" => Problem::Unreachable,
            _ => Problem::Failed,
        }),
        Ok(found) => Ok(found),
        Err(e) => {
            eprintln!("find: {e}");
            Err(Problem::Failed)
        }
    }
}

/// Those that answer within about three seconds.
pub fn machines() -> Vec<Machine> {
    match find(serde_json::json!("machines")) {
        Ok(Found::Machines(machines)) => machines,
        _ => Vec::new(),
    }
}

/// As a guest when `user` is empty.
pub fn folders(address: &str, user: &str, password: &str) -> Result<Vec<Folder>, Problem> {
    match find(serde_json::json!({"folders": {"address": address, "user": user, "password": password}}))? {
        Found::Folders(folders) => Ok(folders),
        _ => Err(Problem::Failed),
    }
}

#[cfg(target_os = "linux")]
fn call<A, R>(method: &str, args: &A) -> Result<R, Problem>
where
    A: serde::Serialize + zbus::zvariant::DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    Ok(proxy(&Connection::system()?)?.call(method, args)?)
}

/// What making this box a server takes: `fliks-storage` and `fliks-fetch`, or a double in tests.
pub trait Host: Send + Sync {
    /// `None`: this box cannot host.
    fn own(&self) -> Option<Own>;
    fn turn(&self, on: bool) -> bool;
    /// Where bringing its file is at.
    fn brought(&self) -> State;
    fn bring(&self);
    fn url(&self) -> &str {
        URL
    }
}

#[cfg(target_os = "linux")]
pub struct System;

#[cfg(target_os = "linux")]
impl Host for System {
    fn own(&self) -> Option<Own> {
        state().ok()
    }

    fn turn(&self, on: bool) -> bool {
        turn(on).is_ok()
    }

    fn brought(&self) -> State {
        Updates::server().read().state
    }

    fn bring(&self) {
        let _ = Updates::server().retry();
        let _ = Updates::server().install_now();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// This box cannot host.
    Unavailable,
    Downloading(u8),
    Installing,
    /// On the box, and has to be turned on.
    Off,
    Starting,
    /// Waits for its first account.
    Ready,
    /// It has accounts: sign in.
    Known,
    NotBrought(Reason),
}

/// `awaits`: whether the server still waits for its first account; `None` until it answers.
pub fn phase(own: Option<&Own>, brought: State, awaits: Option<bool>) -> Phase {
    let Some(own) = own else { return Phase::Unavailable };
    match (own.installed, own.on, awaits) {
        (true, false, _) => Phase::Off,
        (true, true, None) => Phase::Starting,
        (true, true, Some(true)) => Phase::Ready,
        (true, true, Some(false)) => Phase::Known,
        (false, ..) => match brought {
            State::Downloading(percent) => Phase::Downloading(percent),
            State::Ready | State::Installing => Phase::Installing,
            State::Failed(reason) => Phase::NotBrought(reason),
            State::Unknown | State::Current | State::Available | State::Checking => Phase::Downloading(0),
        },
    }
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

    #[test]
    fn each_step_follows_what_the_box_says() {
        let of = |installed, on, brought, awaits| phase(Some(&Own { installed, on, ..Own::default() }), brought, awaits);
        assert_eq!(of(false, false, State::Unknown, None), Phase::Downloading(0));
        assert_eq!(of(false, false, State::Downloading(45), None), Phase::Downloading(45));
        assert_eq!(of(false, false, State::Installing, None), Phase::Installing);
        assert_eq!(of(false, false, State::Failed(Reason::Space), None), Phase::NotBrought(Reason::Space));
        assert_eq!(of(true, false, State::Current, None), Phase::Off);
        assert_eq!(of(true, true, State::Current, None), Phase::Starting);
        assert_eq!(of(true, true, State::Current, Some(true)), Phase::Ready);
        assert_eq!(of(true, true, State::Current, Some(false)), Phase::Known);
        // An update that failed later says nothing of a server that runs.
        assert_eq!(of(true, true, State::Failed(Reason::Download), Some(true)), Phase::Ready);
        assert_eq!(phase(None, State::Unknown, None), Phase::Unavailable);
    }
}
