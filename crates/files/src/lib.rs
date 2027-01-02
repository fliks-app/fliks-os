//! Small reads the box's services share: a file a broken service wrote, what the network says of a neighbour.

#[cfg(target_os = "linux")]
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::path::{Component, Path};
use std::time::Duration;

#[cfg(target_os = "linux")]
use rustix::fs::{Mode, OFlags, open, openat};
use serde_json::{Value, json};

/// Asks `fliks-find`, which alone listens to what the network says.
pub fn ask_find(question: &Value) -> io::Result<Value> {
    let mut socket = UnixStream::connect("/run/fliks-find.sock")?;
    socket.set_read_timeout(Some(Duration::from_secs(30)))?;
    socket.write_all(format!("{question}\n").as_bytes())?;
    let mut answer = String::new();
    socket.take(256 * 1024).read_to_string(&mut answer)?;
    Ok(serde_json::from_str(&answer)?)
}

/// A `.local` name, which only multicast knows.
pub fn resolve_local(name: &str) -> Option<Ipv4Addr> {
    ask_find(&json!({"resolve": {"name": name}})).ok()?["address"].as_str()?.parse().ok()
}

/// The start of a plain file under `folder`, through no link and without ever waiting.
/// Folder by folder: `openat2` does not exist under a service's `RestrictSUIDSGID`.
#[cfg(target_os = "linux")]
pub fn read_inside(folder: &Path, file: &str, most: u64) -> io::Result<String> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let name = |part| if let Component::Normal(name) = part { Ok(name) } else { Err(invalid()) };
    let mut names = Path::new(file).components().map(name).collect::<io::Result<Vec<_>>>()?;
    let last = names.pop().ok_or_else(invalid)?;
    let step = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut at = open(folder, step, Mode::empty())?;
    for name in names {
        at = openat(&at, name, step | OFlags::NOFOLLOW, Mode::empty())?;
    }
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = File::from(openat(&at, last, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    file.take(most).read_to_string(&mut text)?;
    Ok(text)
}

/// The hardware address of a machine of the local network just spoken to: its one mark that the network cannot
/// be asked for. A hostile machine can still copy it.
pub fn mac_of(ip: Ipv4Addr) -> Option<String> {
    in_table(&std::fs::read_to_string("/proc/net/arp").ok()?, ip)
}

/// `/proc/net/arp`: address, type, flags, hardware address; flag 2 once it has answered.
fn in_table(table: &str, ip: Ipv4Addr) -> Option<String> {
    let ip = ip.to_string();
    table.lines().skip(1).find_map(|line| {
        let mut fields = line.split_whitespace();
        let (address, _, flags, mac) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
        let answered = u8::from_str_radix(flags.trim_start_matches("0x"), 16).is_ok_and(|f| f & 2 != 0);
        (address == ip && answered).then(|| mac.to_ascii_lowercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_planted_file_gives_nothing() {
        let dir = std::env::temp_dir().join(format!("fliks-files-{}", std::process::id()));
        let app = dir.join("app");
        fs::create_dir_all(app.join("conf")).unwrap();
        fs::write(dir.join("secret"), "secret").unwrap();
        fs::write(app.join("conf/code"), "123456 and more").unwrap();
        symlink("../../secret", app.join("conf/link")).unwrap();
        symlink("..", app.join("up")).unwrap();
        rustix::fs::mknodat(rustix::fs::CWD, app.join("conf/pipe"), rustix::fs::FileType::Fifo, Mode::RUSR, 0).unwrap();
        assert_eq!(read_inside(&app, "conf/code", 6).unwrap(), "123456");
        for planted in ["conf/link", "up/secret", "../secret", "conf/../../secret", "/etc/hostname", "conf/pipe", "conf", ""] {
            assert!(read_inside(&app, planted, 6).is_err(), "{planted}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_an_answered_neighbour_has_an_address() {
        let table = "IP address HW type Flags HW address Mask Device\n\
            192.0.2.7 0x1 0x2 AA:BB:CC:00:11:22 * eth0\n\
            192.0.2.8 0x1 0x0 00:00:00:00:00:00 * eth0\n";
        assert_eq!(in_table(table, [192, 0, 2, 7].into()).as_deref(), Some("aa:bb:cc:00:11:22"));
        assert_eq!(in_table(table, [192, 0, 2, 8].into()), None);
        assert_eq!(in_table(table, [192, 0, 2, 9].into()), None);
    }
}
