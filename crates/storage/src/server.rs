//! The box's own server: turned on and off here, run by systemd (`fliks-server.service`).

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::Path;

use zbus::zvariant::{OwnedObjectPath, SerializeDict, Type};

use crate::{Error, failed};

const SERVICE: &str = "fliks-server.service";
/// The files both services run from: stopping it stops them, the server first.
const FILES: &str = "run-hosting.mount";

#[derive(SerializeDict, Type)]
#[zvariant(signature = "dict")]
pub struct ServerState {
    /// Its file is on the box.
    installed: bool,
    on: bool,
    /// Its process is there. Whether it is ready is for the server to say, `/api/system/health`.
    running: bool,
    /// Asked of whoever creates its first account; drawn by the server at each start.
    code: String,
}

fn installed(server: &Path) -> bool {
    server.join("current.squashfs").exists()
}

pub fn state(server: &Path) -> Result<ServerState, Error> {
    let bus = zbus::blocking::Connection::system()?;
    let unit: OwnedObjectPath = systemd(&bus)?.call("LoadUnit", &SERVICE)?;
    let unit = zbus::blocking::Proxy::new(&bus, "org.freedesktop.systemd1", unit, "org.freedesktop.systemd1.Unit")?;
    let running = unit.get_property::<String>("ActiveState")? == "active";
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
        fs::remove_file(flag).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(failed)?;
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
    fs::write(flag, "").map_err(failed)?;
    systemd(&bus)?.call("StartUnit", &(SERVICE, "replace")).map(|_: OwnedObjectPath| ()).map_err(Error::from)
}

fn systemd(bus: &zbus::blocking::Connection) -> zbus::Result<zbus::blocking::Proxy<'_>> {
    zbus::blocking::Proxy::new(bus, "org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager")
}

fn own(folder: &Path, uid: u32, gid: u32) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    fs::set_permissions(folder, Permissions::from_mode(0o700))?;
    chown(folder, Some(uid), Some(gid))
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
