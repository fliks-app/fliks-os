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
const DB: &str = "fliks-db.service";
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
    /// Of its first start, minutes on a slow card: `creating` then `writing` its database. Empty after that.
    step: String,
}

/// What `fliks-server db-start` leaves in this folder at each step.
fn step(db: &Path) -> &'static str {
    let fresh = db.join("data.new");
    match fresh.exists() {
        // Its own PostgreSQL has run and is stopped: what it made goes to the card.
        true if fresh.join("postmaster.opts").exists() && !fresh.join("postmaster.pid").exists() => "writing",
        false if db.join("data").exists() => "",
        _ => "creating",
    }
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
    Ok(ServerState { installed: installed(server), on: server.join("on").exists(), running, code, step: step(&server.join("db")).into() })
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
    fs::remove_dir_all(OFFERS).or_else(absent).map_err(failed)?;
    set(server, false)?;
    // SIGQUIT, or it writes out all it is about to lose. An error: it was not running.
    let _ = systemd(bus)?.call::<_, _, ()>("KillUnit", &(DB, "main", 3i32));
    stop(bus, FILES)?;
    // Cut on purpose, both may say "failed": the mount does when it is stopped as it starts.
    for unit in [DB, FILES] {
        let _ = systemd(bus)?.call::<_, _, ()>("ResetFailedUnit", &unit);
    }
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

/// The factory reset, before anything has started.
pub fn reset(server: &Path) -> io::Result<()> {
    remove(server).and(clear(server))
}

fn deleted(server: &Path) -> std::path::PathBuf {
    server.with_extension("deleted")
}

/// All that can go goes, whatever a broken server left: its folders come up one by one, so no depth stops it.
/// Only for a folder of root's, with nobody left to write in it.
fn remove(folder: &Path) -> io::Result<()> {
    let (mut done, mut todo, mut name) = (Ok(()), vec![folder.to_path_buf()], 0u64);
    while let Some(dir) = todo.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                done = done.and(absent(error));
                continue;
            }
        };
        for entry in entries {
            let tried = entry.and_then(|entry| {
                let path = entry.path();
                if !entry.file_type()?.is_dir() {
                    return fs::remove_file(path);
                }
                if dir == folder {
                    todo.push(path);
                    return Ok(());
                }
                let mut up = folder.join(name.to_string());
                while up.symlink_metadata().is_ok() {
                    name += 1;
                    up = folder.join(name.to_string());
                }
                fs::rename(path, &up).map(|()| todo.push(up))
            });
            done = done.and(tried);
        }
        if dir != folder {
            done = done.and(fs::remove_dir(&dir));
        }
    }
    done.and_then(|()| fs::remove_dir(folder).or_else(absent))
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
    use std::fs;
    use std::path::Path;

    #[test]
    fn a_server_goes_whatever_it_left() {
        let top = std::env::temp_dir().join(format!("fliks-remove-{}", std::process::id()));
        let _ = super::remove(&top);
        let deep = top.join("server/app");
        fs::create_dir_all(top.join("server/shares")).unwrap();
        fs::write(top.join("server/shares/nas"), "password").unwrap();
        fs::write(top.join("film"), "").unwrap();
        fs::create_dir_all(&deep).unwrap();
        std::os::unix::fs::symlink(&top, deep.join("link")).unwrap();
        // Named as the folders that come up are.
        fs::create_dir_all(top.join("server/0/x/0")).unwrap();
        // Deeper than a path can say, and than files can be open: made from the inside, each one moved into the next.
        let (chain, next) = (top.join("chain"), top.join("next"));
        fs::create_dir(&chain).unwrap();
        for _ in 0..5000 {
            fs::create_dir(&next).unwrap();
            fs::rename(&chain, next.join("d")).unwrap();
            fs::rename(&next, &chain).unwrap();
        }
        fs::rename(&chain, deep.join("d")).unwrap();

        super::reset(&top.join("server")).unwrap();
        assert!(!top.join("server").exists() && top.join("film").exists());
        super::remove(&top).unwrap();
        super::remove(&top).unwrap();
        assert!(!Path::new(&top).exists());
    }

    #[test]
    fn the_first_start_says_its_steps() {
        let db = std::env::temp_dir().join(format!("fliks-steps-{}", std::process::id()));
        let fresh = db.join("data.new");
        assert_eq!(super::step(&db), "creating");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(fresh.join("postmaster.opts"), "").unwrap();
        std::fs::write(fresh.join("postmaster.pid"), "").unwrap();
        assert_eq!(super::step(&db), "creating");
        std::fs::remove_file(fresh.join("postmaster.pid")).unwrap();
        assert_eq!(super::step(&db), "writing");
        std::fs::rename(&fresh, db.join("data")).unwrap();
        assert_eq!(super::step(&db), "");
        std::fs::remove_dir_all(&db).unwrap();
    }

    #[test]
    fn a_user_is_found_by_its_whole_name() {
        let passwd = "fliks-server-old:x:1:2::/:/bin/false\nfliks-server:x:971:972::/:/bin/false\n";
        assert_eq!(super::ids(passwd, "fliks-server"), Some((971, 972)));
        assert_eq!(super::ids(passwd, "fliks"), None);
    }
}
