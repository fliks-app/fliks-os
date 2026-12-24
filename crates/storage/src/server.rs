//! The box's own server: turned on and off here, run by systemd (`fliks-server.service`).

use std::fs::{self, DirBuilder, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, chown};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use zbus::zvariant::{OwnedObjectPath, SerializeDict, Type};

use crate::{Error, failed};

const SERVICE: &str = "fliks-server.service";
/// The files both services run from: stopping it stops them, the server first.
const FILES: &str = "run-hosting.mount";
/// The second one starts the first as long as there is something to install or to try.
const UPDATE: [&str; 2] = ["fliks-server-update.service", "fliks-server-update.path"];
/// There while an update is put in place or tried.
const INSTALLING: &str = "/run/fliks-server.installing";
/// What the app asked of the updater, and what is being downloaded.
const OFFERS: &str = "/data/fliks/server";
/// Longer than what the server and its database may take to stop.
const STOP: Duration = Duration::from_secs(180);

#[derive(SerializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct ServerState {
    /// Its file is on the box.
    installed: bool,
    on: bool,
    /// Its process is there. Whether it is ready is for the server to say, `/api/auth/setup`.
    running: bool,
    /// Asked of whoever creates its first account; drawn by the server at each start.
    code: String,
}

fn installed(server: &Path) -> bool {
    server.join("current.squashfs").exists()
}

pub fn state(server: &Path) -> Result<ServerState, Error> {
    let bus = zbus::blocking::Connection::system()?;
    let running = unit_state(&bus, SERVICE)? == "active";
    // The server's own file: six digits, or nothing.
    let code = fliks_files::read_inside(&server.join("app"), "conf/.setup-code", 6).unwrap_or_default();
    let code = if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) { code } else { String::new() };
    Ok(ServerState { installed: installed(server), on: server.join("on").exists(), running, code })
}

/// Off keeps everything: the library is there when it is turned on again.
pub fn set(server: &Path, on: bool) -> Result<(), Error> {
    let bus = zbus::blocking::Connection::system()?;
    let flag = server.join("on");
    if !on {
        fs::remove_file(flag).or_else(absent).map_err(failed)?;
        return systemd(&bus)?.call("StopUnit", &(FILES, "replace")).map(|_: OwnedObjectPath| ()).map_err(Error::from);
    }
    if !installed(server) {
        return Err(Error::NotFound("server".into()));
    }
    let users = fs::read_to_string("/etc/passwd").map_err(failed)?;
    for (folder, user) in [("db", "fliks-db"), ("app", "fliks-server")] {
        let (uid, gid) = ids(&users, user).ok_or_else(|| Error::Failed(format!("no user {user}")))?;
        own(&server.join(folder), uid, gid).map_err(failed)?;
    }
    let (uid, gid) = ids(&users, "fliks-db").ok_or_else(|| Error::Failed("no user fliks-db".into()))?;
    password(&server.join("db-password"), uid, gid).map_err(failed)?;
    fs::write(flag, "").map_err(failed)?;
    systemd(&bus)?.call("StartUnit", &(SERVICE, "replace")).map(|_: OwnedObjectPath| ()).map_err(Error::from)
}

/// With its library and its passwords. The films are not touched.
pub fn delete(server: &Path) -> Result<(), Error> {
    let bus = zbus::blocking::Connection::system()?;
    // An update goes with it, one that waits for a server turned off included.
    let stopped = UPDATE.iter().rev().try_for_each(|unit| stop(&bus, unit));
    let done = stopped.and_then(|()| delete_stopped(&bus, server));
    systemd(&bus)?.call::<_, _, OwnedObjectPath>("StartUnit", &(UPDATE[1], "replace"))?;
    done
}

fn delete_stopped(bus: &zbus::blocking::Connection, server: &Path) -> Result<(), Error> {
    remove(Path::new(OFFERS)).map_err(failed)?;
    set(server, false)?;
    stop(bus, FILES)?;
    // At once for whoever looks: a power cut leaves no half of a server.
    clear(server).map_err(failed)?;
    fs::rename(server, deleted(server)).or_else(absent).map_err(failed)?;
    fs::remove_file(INSTALLING).or_else(absent).map_err(failed)?;
    clear(server).map_err(failed)
}

/// Returns once it has stopped.
fn stop(bus: &zbus::blocking::Connection, unit: &str) -> Result<(), Error> {
    systemd(bus)?.call::<_, _, OwnedObjectPath>("StopUnit", &(unit, "replace"))?;
    let since = Instant::now();
    while !matches!(unit_state(bus, unit)?.as_str(), "inactive" | "failed") {
        if since.elapsed() > STOP {
            return Err(Error::Busy("still running".into()));
        }
        thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

/// What a deletion cut short left behind.
pub fn clear(server: &Path) -> io::Result<()> {
    remove(&deleted(server))
}

fn deleted(server: &Path) -> std::path::PathBuf {
    server.with_extension("deleted")
}

fn remove(folder: &Path) -> io::Result<()> {
    fs::remove_dir_all(folder).or_else(absent)
}

fn absent(error: io::Error) -> io::Result<()> {
    if error.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(error) }
}

fn unit_state(bus: &zbus::blocking::Connection, unit: &str) -> zbus::Result<String> {
    let unit: OwnedObjectPath = systemd(bus)?.call("LoadUnit", &unit)?;
    zbus::blocking::Proxy::new(bus, "org.freedesktop.systemd1", unit, "org.freedesktop.systemd1.Unit")?.get_property("ActiveState")
}

fn systemd(bus: &zbus::blocking::Connection) -> zbus::Result<zbus::blocking::Proxy<'_>> {
    zbus::blocking::Proxy::new(bus, "org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager")
}

fn own(folder: &Path, uid: u32, gid: u32) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    chown(folder, Some(uid), Some(gid))
}

/// Out of the database's folder: systemd reads it as root, and nobody else may put a link in its place.
fn password(file: &Path, uid: u32, gid: u32) -> io::Result<()> {
    if !file.exists() {
        let mut bytes = [0; 32];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let new = file.with_extension("new");
        let mut out = File::create(&new)?;
        out.write_all(text.as_bytes())?;
        out.sync_all()?;
        fs::rename(new, file)?;
    }
    chown(file, Some(uid), Some(gid))
}

fn ids(passwd: &str, user: &str) -> Option<(u32, u32)> {
    let mut fields = passwd.lines().map(|line| line.split(':')).find(|fields| fields.clone().next() == Some(user))?.skip(2);
    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_user_is_found_by_its_whole_name() {
        let passwd = "fliks-server-old:x:1:2::/:/bin/false\nfliks-server:x:971:972::/:/bin/false\n";
        assert_eq!(super::ids(passwd, "fliks-server"), Some((971, 972)));
        assert_eq!(super::ids(passwd, "fliks"), None);
    }
}
