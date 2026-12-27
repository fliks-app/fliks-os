//! `fliks-storage`: mounts USB disks and network folders under `/media` for the box's own server, and turns it on and off.
//! Runs as root and answers the app on the system bus.

mod disks;
mod find;
mod mount;
mod server;
mod shares;

use std::cell::LazyCell;
use std::collections::HashMap;
use std::fs::{self, Permissions};
use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use disks::Disk;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify;
use rustix::io::Errno;
use shares::Share;
use zbus::zvariant::{SerializeDict, Type};

const NAME: &str = "media.fliks.Storage";
const PATH: &str = "/media/fliks/Storage";
/// udev touches a file there once it knows a disk that came or went.
const EVENTS: &str = "/run/fliks-storage";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "media.fliks.Storage.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// Something in the request is not acceptable.
    Invalid(String),
    /// No server on this box: nothing is mounted for nobody.
    NotHosting(String),
    NameTaken(String),
    /// No such disk or folder, here or on the NAS.
    NotFound(String),
    /// Still being read or written.
    Busy(String),
    /// Wrong user or password, or no right to this folder.
    Denied(String),
    Unreachable(String),
    /// Another machine than the kept one answers at that address.
    OtherDevice(String),
    /// The NAS only speaks a version that is too old.
    Unsupported(String),
    Failed(String),
}

#[derive(SerializeDict, Type, PartialEq)]
#[zvariant(signature = "dict")]
struct DiskState {
    name: String,
    label: String,
    size: u64,
    free: u64,
    mounted: bool,
    writable: bool,
    /// Empty, `format`, `encrypted` or `damaged`.
    problem: String,
}

#[derive(SerializeDict, Type, PartialEq)]
#[zvariant(signature = "dict")]
struct ShareState {
    name: String,
    kind: String,
    host: String,
    path: String,
    user: String,
    mounted: bool,
    writable: bool,
    /// Empty, `denied`, `not-found`, `unreachable`, `other-device`, `unsupported` or `failed`.
    problem: String,
}

/// `/media/usb` or `/media/net`.
struct Place {
    folder: PathBuf,
    /// Held by whoever mounts or unmounts there, for as long as a NAS takes to answer.
    work: Mutex<()>,
    /// Why the last mount failed, by name.
    problems: Mutex<HashMap<String, &'static str>>,
}

impl Place {
    /// For the media group only: some formats let everyone into the top folder of a disk.
    fn new(folder: &str, gid: &str) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        chown(folder, None, gid.parse().ok())?;
        fs::set_permissions(folder, Permissions::from_mode(0o750))?;
        Ok(Self { folder: folder.into(), work: Mutex::default(), problems: Mutex::default() })
    }

    fn problem(&self, name: &str) -> Option<&'static str> {
        lock(&self.problems).get(name).copied()
    }

    /// Says whether it is news.
    fn set_problem(&self, name: &str, problem: Option<&'static str>) -> bool {
        let mut problems = lock(&self.problems);
        let before = match problem {
            Some(problem) => problems.insert(name.into(), problem),
            None => problems.remove(name),
        };
        before != problem
    }

    fn mount(&self, name: &str) -> Option<mount::Mount> {
        let target = self.folder.join(name);
        mount::under(&self.folder).into_iter().find(|m| m.target == target)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Storage {
    /// Exists on a box that hosts a server.
    server: PathBuf,
    usb: Place,
    net: Place,
    gid: String,
    /// Network folders as they were refused at a new address.
    refused: Mutex<Vec<Share>>,
}

/// The machines of the network, searched only when first read.
type Machines = LazyCell<Vec<find::Machine>>;

impl Storage {
    fn new() -> io::Result<Self> {
        let groups = fs::read_to_string("/etc/group")?;
        let gid = groups.lines().find_map(|line| line.strip_prefix("fliks-media:")?.split(':').nth(1)).ok_or(io::ErrorKind::NotFound)?;
        let server = PathBuf::from("/data/server");
        // Tried again at the next start: the disks must not wait for it.
        let _ = server::clear(&server).inspect_err(|error| eprintln!("deleted server: {error}"));
        Ok(Self {
            server,
            usb: Place::new("/media/usb", gid)?,
            net: Place::new("/media/net", gid)?,
            gid: gid.into(),
            refused: Mutex::default(),
        })
    }

    fn shares(&self) -> PathBuf {
        self.server.join("shares")
    }

    /// An empty file per disk the user lets the server write on.
    fn allowed(&self, disk: &str) -> PathBuf {
        self.server.join("writable").join(disk)
    }

    /// Lets go of the disks that left and mounts the ones that came. Says whether the box hosts a server.
    fn scan(&self) -> bool {
        let _work = lock(&self.usb.work);
        let (disks, hosting) = (disks::all(), self.server.is_dir());
        for old in mount::under(&self.usb.folder) {
            if !hosting || !disks.iter().any(|disk| disk.dev == old.dev && self.usb.folder.join(&disk.name) == old.target) {
                eprintln!("{}: gone", old.target.display());
                let _ = mount::detach(&old.target, true);
            }
        }
        lock(&self.usb.problems).retain(|name, _| disks.iter().any(|disk| disk.name == *name));
        if !hosting {
            return false;
        }
        for disk in disks.iter().filter(|disk| disk.unreadable().is_none()) {
            // A damaged disk is tried once each time it is plugged in.
            if self.usb.problem(&disk.name).is_some() || self.usb.mount(&disk.name).is_some() {
                continue;
            }
            let target = self.usb.folder.join(&disk.name);
            let writable = self.allowed(&disk.name).exists();
            let done =
                disk.mount(&target, &self.gid, writable).or_else(|e| if writable { disk.mount(&target, &self.gid, false) } else { Err(e) });
            match done {
                Ok(()) => eprintln!("{}: mounted", target.display()),
                Err(error) => {
                    eprintln!("{}: {error}", target.display());
                    self.usb.set_problem(&disk.name, Some("damaged"));
                }
            }
        }
        true
    }

    /// Tries the folders that are not there and follows those whose machine moved. Says whether some are still awaited.
    fn retry(&self) -> bool {
        let mut waiting = false;
        // One search of the network serves every folder that waits.
        let machines: Machines = LazyCell::new(find::machines);
        for share in shares::all(&self.shares()) {
            let _work = lock(&self.net.work);
            // Removed meanwhile, or refused: many NAS lock the account after a few wrong passwords.
            let left = !self.shares().join(&share.name).exists();
            if left || self.net.problem(&share.name) == Some("denied") {
                continue;
            }
            let done = match self.net.mount(&share.name) {
                // Never let go for silence alone: the server would see an empty folder.
                Some(mount) => {
                    let Some(from) = mount.address.filter(|&from| !share.answers(from)) else { continue };
                    if share.nameless() {
                        continue;
                    }
                    let Some(done) = self.follow(&share, from, &machines) else {
                        waiting = true;
                        continue;
                    };
                    Ok(done)
                }
                None => self.reconnect(&share, &machines),
            };
            let problem = done.map(|(share, mac)| self.keep(share, mac, &machines)).map_err(|error| (problem(&error), error));
            let news = self.net.set_problem(&share.name, problem.as_ref().err().map(|(name, _)| *name));
            match &problem {
                Ok(()) => eprintln!("{}: mounted", share.name),
                Err((_, error)) if news => eprintln!("{}: {error}", share.name),
                Err(_) => {}
            }
            waiting |= problem.is_err_and(|(name, _)| name != "denied");
        }
        waiting
    }

    fn attach(&self, share: Share) -> Result<(Share, String), Error> {
        share.mount(&self.net.folder, &self.gid).map(|mac| (share, mac))
    }

    /// Mounts a folder over itself at its machine's new address; `None` leaves it as it is.
    fn follow(&self, share: &Share, from: IpAddr, machines: &Machines) -> Option<(Share, String)> {
        let there = self.elsewhere(share, Some(from), machines)?;
        // NFS knows a server by its identity and would reuse the dead connection; it has no password to lock.
        if there.kind == "nfs" {
            let _ = mount::detach(&self.net.folder.join(&there.name), true);
        }
        match self.attach(there.clone()) {
            Ok(done) => Some(done),
            Err(error) => {
                if matches!(error, Error::Denied(_)) {
                    self.refuse(there, &error);
                }
                None
            }
        }
    }

    /// A password refused at a new address is not sent there again: it locks accounts.
    fn refuse(&self, there: Share, error: &Error) {
        eprintln!("{}: {error}", there.name);
        lock(&self.refused).push(there);
    }

    /// Mounts a folder that is not there, at its machine's new address if it moved.
    fn reconnect(&self, share: &Share, machines: &Machines) -> Result<(Share, String), Error> {
        let error = match self.attach(share.clone()) {
            Err(error @ (Error::Unreachable(_) | Error::OtherDevice(_))) => error,
            done => return done,
        };
        match self.elsewhere(share, None, machines) {
            Some(there) => match self.attach(there.clone()) {
                // Not the kept address: whoever refused may not be the machine, which is still awaited.
                Err(refused @ Error::Denied(_)) if there.host != share.host => {
                    self.refuse(there, &refused);
                    Err(error)
                }
                done => done,
            },
            // Without a password there is nothing to protect.
            None if share.password.is_empty() && matches!(error, Error::OtherDevice(_)) => self.attach(share.anyone()),
            None => Err(error),
        }
    }

    /// The folder where the kept machine answers now, other than at `from`.
    fn elsewhere(&self, share: &Share, from: Option<IpAddr>, machines: &Machines) -> Option<Share> {
        if share.mac.is_empty() {
            return None;
        }
        let found = share.hosts(|| machines).into_iter().map(|host| Share { host, ..share.clone() });
        found.filter(|there| !lock(&self.refused).contains(there)).find(|there| there.is_at(from))
    }

    /// Saved once it has worked, when its machine or address is news.
    fn keep(&self, mut share: Share, mac: String, machines: &Machines) {
        // A folder added without its machine's name learns it where its hardware address answers.
        if share.nameless() && !mac.is_empty() {
            share.machine = machines.iter().find(|m| m.address == share.host).map(|m| m.name.clone()).unwrap_or_default();
        }
        // Unreadable this time: what is known stays.
        let mac = if mac.is_empty() { share.mac.clone() } else { mac };
        let kept = shares::all(&self.shares()).into_iter().find(|s| s.name == share.name);
        if kept.is_some_and(|k| k.host != share.host || k.mac != mac || k.machine != share.machine)
            && let Err(error) = (Share { mac, ..share }).save(&self.shares())
        {
            eprintln!("share not saved: {error}");
        }
    }

    fn disk(&self, name: &str) -> Result<Disk, Error> {
        disks::all().into_iter().find(|disk| disk.name == name).ok_or_else(|| Error::NotFound("disk".into()))
    }

    fn disk_states(&self) -> Vec<DiskState> {
        let state = |disk: Disk| {
            let mount = self.usb.mount(&disk.name);
            DiskState {
                size: disk.size,
                free: mount.as_ref().and_then(|m| rustix::fs::statvfs(&m.target).ok()).map_or(0, |s| s.f_bavail * s.f_frsize),
                mounted: mount.is_some(),
                writable: mount.is_some_and(|m| m.writable),
                problem: disk.unreadable().or(self.usb.problem(&disk.name)).unwrap_or_default().into(),
                name: disk.name,
                label: disk.label,
            }
        };
        disks::all().into_iter().map(state).collect()
    }

    fn share_states(&self) -> Vec<ShareState> {
        let state = |share: Share| ShareState {
            mounted: self.net.mount(&share.name).is_some(),
            problem: self.net.problem(&share.name).unwrap_or_default().into(),
            name: share.name,
            kind: share.kind,
            host: share.host,
            path: share.path,
            user: share.user,
            writable: share.writable,
        };
        shares::all(&self.shares()).into_iter().map(state).collect()
    }

    /// Everything on that disk, not only this part of it: it can be unplugged afterwards.
    fn eject(&self, name: &str) -> Result<(), Error> {
        // One part in use: the others, already let go, are mounted again.
        self.let_go(name).inspect_err(|_| _ = self.scan())
    }

    fn let_go(&self, name: &str) -> Result<(), Error> {
        let _work = lock(&self.usb.work);
        let disk = self.disk(name)?;
        let whole = disk.whole();
        let parts: Vec<_> = disks::all()
            .into_iter()
            .filter(|part| part.whole() == whole)
            .filter_map(|part| self.usb.mount(&part.name).map(|mount| (part, mount)))
            .collect();
        let written = || parts.iter().filter(|(_, mount)| mount.writable);
        // The kernel writes out what is left, and refuses while a file is open for writing.
        let done = written().try_for_each(|(part, mount)| part.set_writable(&mount.target, &self.gid, false)).and_then(|()| {
            let read: Vec<_> = parts.iter().filter(|(_, mount)| mount::detach(&mount.target, false).is_err()).collect();
            // Analysing its films takes hours; nothing is lost on a disk that is only read.
            if !read.is_empty() && !unwatched() {
                return Err(Errno::BUSY);
            }
            read.iter().try_for_each(|(_, mount)| mount::detach(&mount.target, true))
        });
        if let Err(error) = done {
            // Those already let go are not there: the next scan mounts them as they were.
            for (part, mount) in written() {
                let _ = part.set_writable(&mount.target, &self.gid, true);
            }
            return Err(busy(error));
        }
        disk.power_off();
        Ok(())
    }

    fn set_writable(&self, name: &str, writable: bool) -> Result<(), Error> {
        let _work = lock(&self.usb.work);
        let disk = self.disk(name)?;
        let mount = self.usb.mount(&disk.name).ok_or_else(|| Error::NotFound("not mounted".into()))?;
        disk.set_writable(&mount.target, &self.gid, writable).map_err(busy)?;
        let allowed = self.allowed(&disk.name);
        if writable {
            fs::create_dir_all(self.server.join("writable")).and_then(|()| fs::write(allowed, "")).map_err(failed)
        } else {
            fs::remove_file(allowed).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(failed)
        }
    }

    /// Kept only once it has worked.
    fn add_share(&self, share: Share) -> Result<(), Error> {
        if !self.server.is_dir() {
            return Err(Error::NotHosting("no server here".into()));
        }
        let mut share = share.checked()?;
        let _work = lock(&self.net.work);
        let others = shares::all(&self.shares());
        if others.iter().any(|s| s.same_folder(&share)) {
            return Err(Error::NameTaken(share.name));
        }
        share.name = Share::free_name(&share.name, &others);
        share.mac = share.mount(&self.net.folder, &self.gid)?;
        share.machine = announced(&share.host);
        self.net.set_problem(&share.name, None);
        share.save(&self.shares()).map_err(|error| {
            let _ = mount::detach(&self.net.folder.join(&share.name), true);
            failed(error)
        })
    }

    /// The user's yes to the machine that answers at the folder's address now.
    fn accept_share(&self, name: &str) -> Result<(), Error> {
        let _work = lock(&self.net.work);
        let share = shares::all(&self.shares()).into_iter().find(|share| share.name == name);
        let share = share.ok_or_else(|| Error::NotFound("share".into()))?.anyone();
        if self.net.mount(&share.name).is_some() {
            return Ok(());
        }
        let (mut share, mac) = self.attach(share)?;
        share.machine = announced(&share.host);
        self.net.set_problem(&share.name, None);
        self.keep(share, mac, &LazyCell::new(find::machines));
        Ok(())
    }

    fn remove_share(&self, name: &str) -> Result<(), Error> {
        let _work = lock(&self.net.work);
        // Found by its name in the list, never by a path made from it.
        let share =
            shares::all(&self.shares()).into_iter().find(|share| share.name == name).ok_or_else(|| Error::NotFound("share".into()))?;
        fs::remove_file(self.shares().join(&share.name)).map_err(failed)?;
        self.net.set_problem(&share.name, None);
        // At once: the NAS may be off for good.
        self.net.mount(&share.name).map_or(Ok(()), |mount| mount::detach(&mount.target, true).map_err(busy))
    }
}

impl Storage {
    /// Nothing stays mounted for nobody.
    fn delete_server(&self) -> Result<(), Error> {
        let deleted = server::delete(&self.server);
        // Out of the way, even when something of it is left on the card.
        if self.server.is_dir() {
            return deleted;
        }
        let _work = lock(&self.net.work);
        for share in mount::under(&self.net.folder) {
            let _ = mount::detach(&share.target, true);
        }
        lock(&self.net.problems).clear();
        // Wakes the main loop, which lets go of the disks.
        fs::write(Path::new(EVENTS).join("server"), "").map_err(failed)?;
        deleted
    }
}

fn problem(error: &Error) -> &'static str {
    match error {
        Error::Denied(_) => "denied",
        Error::NotFound(_) => "not-found",
        Error::Unreachable(_) => "unreachable",
        Error::OtherDevice(_) => "other-device",
        Error::Unsupported(_) => "unsupported",
        _ => "failed",
    }
}

/// The name the machine at this address announces, to know it again when it moves.
fn announced(host: &str) -> String {
    if host.parse::<Ipv4Addr>().is_err() {
        return String::new();
    }
    find::machines().into_iter().find(|m| m.address == host).map(|m| m.name).unwrap_or_default()
}

/// Nobody plays anything from the box's own server, and it said so.
fn unwatched() -> bool {
    Command::new("/usr/libexec/fliks-fetch").args(["ask", "watched"]).status().is_ok_and(|done| done.code() == Some(1))
}

fn busy(error: Errno) -> Error {
    if error == Errno::BUSY { Error::Busy(error.to_string()) } else { Error::Failed(error.to_string()) }
}

fn failed(error: io::Error) -> Error {
    Error::Failed(error.to_string())
}

struct Bus(Arc<Storage>);

impl Bus {
    /// Away from the bus: a slow NAS never holds back another call.
    async fn work<T: Send + 'static>(&self, work: impl FnOnce(&Storage) -> T + Send + 'static) -> T {
        let storage = self.0.clone();
        blocking::unblock(move || work(&storage)).await
    }
}

#[zbus::interface(name = "media.fliks.Storage")]
impl Bus {
    async fn disks(&self) -> Vec<DiskState> {
        self.work(Storage::disk_states).await
    }

    async fn eject(&self, name: String) -> Result<(), Error> {
        self.work(move |storage| storage.eject(&name)).await
    }

    async fn set_writable(&self, name: String, writable: bool) -> Result<(), Error> {
        self.work(move |storage| storage.set_writable(&name, writable)).await
    }

    async fn shares(&self) -> Vec<ShareState> {
        self.work(Storage::share_states).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn add_share(
        &self,
        name: String,
        kind: String,
        host: String,
        path: String,
        user: String,
        password: String,
        writable: bool,
    ) -> Result<(), Error> {
        self.work(move |storage| storage.add_share(Share { name, kind, host, path, user, password, writable, ..Share::default() })).await
    }

    async fn accept_share(&self, name: String) -> Result<(), Error> {
        self.work(move |storage| storage.accept_share(&name)).await
    }

    async fn remove_share(&self, name: String) -> Result<(), Error> {
        self.work(move |storage| storage.remove_share(&name)).await
    }

    async fn server(&self) -> Result<server::ServerState, Error> {
        self.work(|storage| server::state(&storage.server)).await
    }

    async fn set_server(&self, on: bool) -> Result<(), Error> {
        self.work(move |storage| server::set(&storage.server, on)).await
    }

    async fn delete_server(&self) -> Result<(), Error> {
        self.work(Storage::delete_server).await
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let [_, word, server] = &std::env::args().collect::<Vec<_>>()[..]
        && word == "reset"
    {
        return Ok(server::reset(Path::new(server))?);
    }
    let storage = Arc::new(Storage::new()?);
    let bus = zbus::blocking::connection::Builder::system()?.name(NAME)?.serve_at(PATH, Bus(storage.clone()))?.build()?;
    let events = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    inotify::add_watch(&events, EVENTS, inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB | inotify::WatchFlags::CLOSE_WRITE)?;

    // On its own thread: a NAS that does not answer never delays a disk.
    let (nas, signal) = (storage.clone(), bus.clone());
    thread::spawn(move || {
        let mut before = nas.share_states();
        let mut wait = 0;
        loop {
            let waiting = nas.retry();
            changed(&signal, &mut before, nas.share_states());
            // A folder that stays away is tried less and less often.
            wait = if waiting { (wait * 2).clamp(15, 120) } else { 0 };
            thread::sleep(Duration::from_secs(if waiting { wait } else { 60 }));
        }
    });

    let mut before = storage.disk_states();
    loop {
        // Not asked again below: a folder made since then has had no disk mounted yet.
        let hosting = storage.scan();
        changed(&bus, &mut before, storage.disk_states());
        let since = Instant::now();
        // The server's folder has no event: looked at now and then until it is there.
        let wait = Timespec { tv_sec: if hosting { 3600 } else { 5 }, tv_nsec: 0 };
        let _ = poll(&mut [PollFd::new(&events, PollFlags::IN)], Some(&wait));
        // The parts of a disk come one by one.
        thread::sleep(Duration::from_millis(300).saturating_sub(since.elapsed()));
        while matches!(rustix::io::read(&events, &mut [0; 4096]), Ok(1..)) {}
    }
}

fn changed<T: PartialEq>(bus: &zbus::blocking::Connection, before: &mut T, now: T) {
    if *before != now {
        *before = now;
        let _ = bus.emit_signal(None::<&str>, PATH, NAME, "Changed", &());
    }
}
