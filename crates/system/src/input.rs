//! Remotes and keyboards read from evdev, found through sysfs, coming and going.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use fliks_core::focus::Key;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify;

use crate::remotes::{DeviceId, UserMaps};

const DEV: &str = "/dev/input";
pub(crate) const SYS: &str = "/sys/class/input";
/// `struct input_event`: two longs of time, then type, code, value.
const RECORD: usize = 2 * size_of::<usize>() + 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub node: PathBuf,
    pub name: String,
    pub id: DeviceId,
    /// The Bluetooth address, empty for the others.
    pub address: String,
    /// The TV's remote through HDMI: listed even when the TV sends nothing.
    pub cec: bool,
    /// Has arrows and OK: enough to get around.
    pub navigates: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Press,
    Repeat,
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Added(Device),
    Removed(Device),
    /// The process may not read this device.
    Denied(Device),
    /// `key` is `None` for a button no map knows, to be learnt.
    Button {
        device: DeviceId,
        code: u16,
        key: Option<Key>,
        action: Action,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Controls are there but none can be read: the user is not in the `input` group.
    Denied,
}

/// The connected devices that look like a remote or a keyboard.
pub fn devices() -> Vec<Device> {
    scan(Path::new(DEV), Path::new(SYS))
}

/// Events of every control, plugged now or later.
pub fn watch(maps: Arc<RwLock<UserMaps>>) -> Result<Receiver<Event>, Error> {
    watch_in(DEV.into(), SYS.into(), maps)
}

/// `watch` on other directories than the system's.
pub fn watch_in(dev: PathBuf, sys: PathBuf, maps: Arc<RwLock<UserMaps>>) -> Result<Receiver<Event>, Error> {
    let found = scan(&dev, &sys);
    let denied = |d: &Device| File::open(&d.node).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied);
    if !found.is_empty() && found.iter().all(denied) {
        return Err(Error::Denied);
    }
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut readers = HashMap::<PathBuf, thread::JoinHandle<()>>::new();
        let mut refused = HashSet::new();
        let nodes = Nodes::new();
        let mut woken = false;
        loop {
            nodes.follow(&dev);
            readers.retain(|_, r| !r.is_finished());
            let found = scan(&dev, &sys);
            refused.retain(|node| found.iter().any(|d| &d.node == node));
            for device in found {
                if readers.contains_key(&device.node) {
                    continue;
                }
                let (tx, maps, node) = (tx.clone(), maps.clone(), device.node.clone());
                match File::open(&node) {
                    Ok(file) => {
                        refused.remove(&node);
                        if tx.send(Event::Added(device.clone())).is_err() {
                            return;
                        }
                        readers.insert(node, thread::spawn(move || read(file, device, &maps, &tx)));
                    }
                    Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                        // udev opens the access just after the node appears.
                        if !woken && refused.insert(node) && tx.send(Event::Denied(device)).is_err() {
                            return;
                        }
                    }
                    // Gone or not ready: the next scan tries again.
                    Err(_) => {}
                }
            }
            woken = nodes.wait();
        }
    });
    Ok(rx)
}

/// Tells when a device node appears or its access changes.
struct Nodes(Option<OwnedFd>);

impl Nodes {
    fn new() -> Self {
        Self(inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK).ok())
    }

    /// The folder only exists once a device does: asked again before each scan.
    fn follow(&self, dev: &Path) {
        if let Some(fd) = &self.0 {
            let _ = inotify::add_watch(fd, dev, inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB);
        }
    }

    /// Waits a second at most: `false` when nothing happened.
    fn wait(&self) -> bool {
        let second = Duration::from_secs(1);
        let Some(fd) = &self.0 else {
            thread::sleep(second);
            return false;
        };
        let timeout = Timespec { tv_sec: 1, tv_nsec: 0 };
        let woken = poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&timeout)).is_ok_and(|n| n > 0);
        while rustix::io::read(fd, &mut [0u8; 4096]).is_ok() {}
        woken
    }
}

/// Turns the records of one device into events until it goes away.
fn read(mut file: impl Read, device: Device, maps: &RwLock<UserMaps>, tx: &Sender<Event>) {
    let mut record = [0; RECORD];
    let mut held = HashMap::new();
    while file.read_exact(&mut record).is_ok() {
        let at = RECORD - 8;
        let kind = u16::from_ne_bytes([record[at], record[at + 1]]);
        let code = u16::from_ne_bytes([record[at + 2], record[at + 3]]);
        let value = i32::from_ne_bytes([record[at + 4], record[at + 5], record[at + 6], record[at + 7]]);
        // Type 1 is a key.
        if kind != 1 {
            continue;
        }
        let action = match value {
            0 => Action::Release,
            1 => Action::Press,
            2 => Action::Repeat,
            _ => continue,
        };
        let key = maps.read().unwrap_or_else(|e| e.into_inner()).key(device.id, code);
        match action {
            Action::Release => held.remove(&code),
            _ => held.insert(code, key),
        };
        if tx.send(Event::Button { device: device.id, code, key, action }).is_err() {
            return;
        }
    }
    // A device that vanishes never releases its buttons.
    for (code, key) in held {
        let _ = tx.send(Event::Button { device: device.id, code, key, action: Action::Release });
    }
    let _ = tx.send(Event::Removed(device));
}

fn scan(dev: &Path, sys: &Path) -> Vec<Device> {
    let mut found: Vec<_> = entries(sys)
        .filter_map(|(node, info)| {
            let keys = attribute(&info, "capabilities/key");
            is_control(&keys).then(|| Device {
                navigates: navigates(&keys),
                node: dev.join(node),
                name: attribute(&info, "name"),
                id: DeviceId { vendor: hex(&attribute(&info, "id/vendor")), product: hex(&attribute(&info, "id/product")) },
                address: attribute(&info, "uniq"),
                cec: hex(&attribute(&info, "id/bustype")) == 0x1e,
            })
        })
        .collect();
    found.sort_by(|a, b| a.node.cmp(&b.node));
    found
}

/// Whether a control has an input device for this Bluetooth address.
pub(crate) fn has_address(sys: &Path, address: &str) -> bool {
    entries(sys).any(|(_, info)| attribute(&info, "uniq").eq_ignore_ascii_case(address))
}

fn entries(sys: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    fs::read_dir(sys).into_iter().flatten().flatten().filter_map(|entry| {
        let node = entry.file_name().into_string().ok()?;
        node.starts_with("event").then(|| (node, entry.path().join("device")))
    })
}

fn attribute(info: &Path, name: &str) -> String {
    fs::read_to_string(info.join(name)).unwrap_or_default().trim_end().to_string()
}

fn hex(text: &str) -> u16 {
    u16::from_str_radix(text, 16).unwrap_or(0)
}

/// Arrows, or media and navigation buttons; a lone power button or a mouse is not a control.
fn is_control(bitmap: &str) -> bool {
    let has = key_bits(bitmap);
    // Arrows; or play/pause, home page, back, play CD, OK.
    [103, 108, 105, 106].into_iter().all(&has) || [164, 172, 158, 200, 352].into_iter().any(has)
}

/// Arrows, and one of Enter, keypad Enter, OK, Select.
fn navigates(bitmap: &str) -> bool {
    let has = key_bits(bitmap);
    [103, 108, 105, 106].into_iter().all(&has) && [28, 96, 352, 353].into_iter().any(has)
}

fn key_bits(bitmap: &str) -> impl Fn(usize) -> bool {
    // sysfs prints the bitmap as machine words, the highest first.
    let words: Vec<usize> = bitmap.split_whitespace().rev().map(|w| usize::from_str_radix(w, 16).unwrap_or(0)).collect();
    let bits = usize::BITS as usize;
    move |code: usize| words.get(code / bits).is_some_and(|w| w & (1 << (code % bits)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::Command;

    fn record(kind: u16, code: u16, value: i32) -> Vec<u8> {
        let mut r = vec![0; RECORD - 8];
        r.extend(kind.to_ne_bytes());
        r.extend(code.to_ne_bytes());
        r.extend(value.to_ne_bytes());
        r
    }

    fn bitmap(codes: &[usize]) -> String {
        let bits = usize::BITS as usize;
        let mut words = [0usize; 16];
        for &c in codes {
            words[c / bits] |= 1 << (c % bits);
        }
        words.iter().rev().map(|w| format!("{w:x}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn controls_are_told_from_other_devices() {
        assert!(is_control(&bitmap(&[103, 108, 105, 106, 96])));
        assert!(is_control(&bitmap(&[115, 164])));
        assert!(!is_control(&bitmap(&[116])), "power button");
        assert!(!is_control(&bitmap(&[272, 273, 274])), "mouse");
        assert!(!is_control("0"));
        assert!(navigates(&bitmap(&[103, 108, 105, 106, 96])));
        assert!(!navigates(&bitmap(&[164, 163, 165])), "a headset's media keys");
    }

    fn fake(sys: &Path, event: &str, name: &str, codes: &[usize]) {
        let info = sys.join(event).join("device");
        fs::create_dir_all(info.join("capabilities")).unwrap();
        fs::create_dir_all(info.join("id")).unwrap();
        for (file, text) in [("name", name), ("uniq", "aa:bb:cc:dd:ee:ff\n"), ("id/vendor", "0171\n"), ("id/product", "043e\n")] {
            fs::write(info.join(file), text).unwrap();
        }
        fs::write(info.join("capabilities/key"), bitmap(codes)).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("fliks-{name}-{}", std::process::id()));
        fs::create_dir_all(root.join("dev")).unwrap();
        fs::create_dir_all(root.join("sys")).unwrap();
        root
    }

    #[test]
    fn controls_nobody_may_read_are_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let root = folder("denied");
        fake(&root.join("sys"), "event0", "AR\n", &[164]);
        fs::write(root.join("dev/event0"), "").unwrap();
        fs::set_permissions(root.join("dev/event0"), fs::Permissions::from_mode(0o0)).unwrap();
        // Root reads anything.
        if File::open(root.join("dev/event0")).is_err() {
            assert_eq!(watch_in(root.join("dev"), root.join("sys"), Arc::default()).unwrap_err(), Error::Denied);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_device_opened_late_is_not_refused() {
        use std::os::unix::fs::PermissionsExt;
        let root = folder("late");
        let (dev, sys) = (root.join("dev"), root.join("sys"));
        let node = dev.join("event0");
        let rx = watch_in(dev, sys.clone(), Arc::default()).unwrap();
        thread::sleep(Duration::from_millis(100));
        fake(&sys, "event0", "AR\n", &[164]);
        fs::write(&node, "").unwrap();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o0)).unwrap();
        thread::sleep(Duration::from_millis(100));
        let given = std::time::Instant::now();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Added(_)));
        assert!(given.elapsed() < Duration::from_millis(300), "found at once, not at the next second");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_device_is_plugged_pressed_and_unplugged() {
        let root = folder("plug");
        let (dev, sys) = (root.join("dev"), root.join("sys"));
        let rx = watch_in(dev.clone(), sys.clone(), Arc::default()).unwrap();

        let node = dev.join("event3");
        assert!(Command::new("mkfifo").arg(&node).status().unwrap().success());
        fake(&sys, "event3", "AR\n", &[103, 108, 105, 106]);
        assert!(has_address(&sys, "AA:BB:CC:DD:EE:FF"));

        // Opening for writing returns once the reader has the other end.
        let mut pipe = fs::OpenOptions::new().write(true).open(&node).unwrap();
        let id = DeviceId { vendor: 0x171, product: 0x43e };
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(next(), Event::Added(d) if d.id == id && d.name == "AR"));
        for (kind, code, value) in [(4, 4, 7), (1, 403, 1), (0, 0, 0), (1, 403, 2), (1, 403, 0), (1, 116, 1)] {
            pipe.write_all(&record(kind, code, value)).unwrap();
        }
        let button = |code, key, action| Event::Button { device: id, code, key, action };
        assert_eq!(next(), button(403, Some(Key::Rewind), Action::Press));
        assert_eq!(next(), button(403, Some(Key::Rewind), Action::Repeat));
        assert_eq!(next(), button(403, Some(Key::Rewind), Action::Release));
        assert_eq!(next(), button(116, None, Action::Press));
        fs::remove_file(&node).unwrap();
        drop(pipe);
        assert_eq!(next(), button(116, None, Action::Release));
        assert!(matches!(next(), Event::Removed(_)));
        fs::remove_dir_all(root).unwrap();
    }
}
