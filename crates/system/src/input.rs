//! Remotes and keyboards read from evdev, found through sysfs, coming and going.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
#[cfg(target_os = "linux")]
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
#[cfg(target_os = "linux")]
use rustix::event::{PollFd, PollFlags, Timespec, poll};
#[cfg(target_os = "linux")]
use rustix::fs::inotify;

use crate::remotes::{DeviceId, UserMaps};

#[cfg(target_os = "linux")]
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
    /// A Bluetooth headset: BlueZ gives it arrows and OK it does not have.
    pub headset: bool,
    pub gamepad: bool,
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
        /// From a headset: neither a way to control the box nor a reason to wake it.
        headset: bool,
        /// Through HDMI: the TV sends it only while it shows the box.
        cec: bool,
    },
    /// A direction was held for too long: its release is taken for lost, and what it was doing for unwanted.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Controls are there but none can be read: the user is not in the `input` group.
    Denied,
}

/// The connected devices that look like a remote or a keyboard.
#[cfg(target_os = "linux")]
pub fn devices() -> Vec<Device> {
    scan(Path::new(DEV), Path::new(SYS))
}

/// Events of every control, plugged now or later.
#[cfg(target_os = "linux")]
pub fn watch(maps: Arc<RwLock<UserMaps>>) -> Result<Receiver<Event>, Error> {
    watch_in(DEV.into(), SYS.into(), maps)
}

/// `watch` on other directories than the system's.
#[cfg(target_os = "linux")]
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
                        let (ranges, tx) = if device.gamepad { (ranges(&file), repeated(tx)) } else { (RANGES, tx) };
                        readers.insert(node, thread::spawn(move || read(file, device, ranges, &maps, &tx)));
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
#[cfg(target_os = "linux")]
struct Nodes(Option<OwnedFd>);

#[cfg(target_os = "linux")]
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

/// The axes of a gamepad that steer, with the D-pad button each end stands for.
const STICKS: [(u16, u16, u16); 4] = [(0, 546, 547), (1, 544, 545), (16, 546, 547), (17, 544, 545)];
/// Lowest and highest value of each, when the device does not say.
const RANGES: [(i32, i32); 4] = [(-32768, 32767), (-32768, 32767), (-1, 1), (-1, 1)];

#[cfg(target_os = "linux")]
fn ranges(file: &File) -> [(i32, i32); 4] {
    std::array::from_fn(|n| {
        // `struct input_absinfo`: value, minimum, maximum, fuzz, flat, resolution.
        let mut info = [0i32; 6];
        let request = 2u32 << 30 | 24 << 16 | (b'E' as u32) << 8 | (0x40 + u32::from(STICKS[n].0));
        // SAFETY: the request writes those 24 bytes.
        let read = unsafe { libc::ioctl(file.as_raw_fd(), request as libc::Ioctl, info.as_mut_ptr()) } == 0;
        if read && info[2] > info[1] { (info[1], info[2]) } else { RANGES[n] }
    })
}

/// -1 or 1 once past half the way from the middle, kept until back under a third: no burst at the edge. `was`: the same before.
fn tilt(value: i32, (min, max): (i32, i32), was: i32) -> i32 {
    let (twice, span) = (2 * i64::from(value) - i64::from(min) - i64::from(max), i64::from(max) - i64::from(min));
    let way = twice.signum() as i32;
    let times = if way == was { 3 } else { 2 };
    if times * twice.abs() > span { way } else { 0 }
}

const HELD_FOR: Duration = Duration::from_millis(400);
const AGAIN: Duration = Duration::from_millis(100);
/// A release can be lost, with a pad whose battery dies: nothing new for this long ends the repeat.
const STUCK: Duration = Duration::from_secs(10);

/// A gamepad has no repeat of its own: a direction held is sent again, here.
pub fn repeated(out: Sender<Event>) -> Sender<Event> {
    repeated_until(out, STUCK)
}

fn repeated_until(out: Sender<Event>, stuck: Duration) -> Sender<Event> {
    let (tx, events) = channel();
    thread::spawn(move || {
        let mut held: Option<(Event, Instant)> = None;
        let mut heard = Instant::now();
        loop {
            let next = match &held {
                Some((_, at)) => events.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let event = match next {
                Ok(event) => {
                    heard = Instant::now();
                    if let Event::Button { code: code @ 544..=547, action, .. } = &event {
                        match action {
                            Action::Press => held = Some((event.clone(), Instant::now() + HELD_FOR)),
                            Action::Release => {
                                held.take_if(|(e, _)| matches!(e, Event::Button { code: held, .. } if held == code));
                            }
                            Action::Repeat => {}
                        }
                    }
                    event
                }
                Err(RecvTimeoutError::Timeout) => {
                    if held.take_if(|_| heard.elapsed() >= stuck).is_some() {
                        Event::Lost
                    } else {
                        let Some((event, at)) = &mut held else { continue };
                        *at += AGAIN;
                        let mut again = event.clone();
                        if let Event::Button { action, .. } = &mut again {
                            *action = Action::Repeat;
                        }
                        again
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if out.send(event).is_err() {
                return;
            }
        }
    });
    tx
}

/// Turns the records of one device into events until it goes away.
fn read(mut file: impl Read, device: Device, ranges: [(i32, i32); 4], maps: &RwLock<UserMaps>, tx: &Sender<Event>) {
    let mut record = [0; RECORD];
    let mut held = HashMap::new();
    let mut tilted = HashMap::new();
    let mut unknown = HashSet::new();
    while file.read_exact(&mut record).is_ok() {
        let at = RECORD - 8;
        let kind = u16::from_ne_bytes([record[at], record[at + 1]]);
        let code = u16::from_ne_bytes([record[at + 2], record[at + 3]]);
        let value = i32::from_ne_bytes([record[at + 4], record[at + 5], record[at + 6], record[at + 7]]);
        let mut buttons = [None, None];
        match (kind, STICKS.iter().position(|s| s.0 == code)) {
            // Type 1 is a key.
            (1, _) => buttons[0] = Some((code, value)),
            // Type 3 is an axis: a D-pad or a stick, told as buttons.
            (3, Some(n)) if device.gamepad => {
                let (_, low, high) = STICKS[n];
                let was = tilted.get(&code).map_or(0, |&b| if b == low { -1 } else { 1 });
                let now = match tilt(value, ranges[n], was) {
                    0 => None,
                    way => Some(if way < 0 { low } else { high }),
                };
                let was = match now {
                    Some(button) => tilted.insert(code, button),
                    None => tilted.remove(&code),
                };
                if was != now {
                    buttons = [was.map(|b| (b, 0)), now.map(|b| (b, 1))];
                }
            }
            _ => continue,
        }
        for (code, value) in buttons.into_iter().flatten() {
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
            if device.cec && key.is_none() && action == Action::Press && unknown.insert(code) {
                eprintln!("cec: unknown button {code}");
            }
            let event = Event::Button { device: device.id, code, key, action, headset: device.headset, cec: device.cec };
            if tx.send(event).is_err() {
                return;
            }
        }
    }
    // A device that vanishes never releases its buttons.
    for (code, key) in held {
        let _ = tx.send(Event::Button { device: device.id, code, key, action: Action::Release, headset: device.headset, cec: device.cec });
    }
    let _ = tx.send(Event::Removed(device));
}

fn scan(dev: &Path, sys: &Path) -> Vec<Device> {
    let mut found: Vec<_> = entries(sys)
        .filter_map(|(node, info)| {
            let keys = attribute(&info, "capabilities/key");
            let gamepad = is_gamepad(&keys, &attribute(&info, "capabilities/abs"));
            let (bus, address) = (hex(&attribute(&info, "id/bustype")), attribute(&info, "uniq"));
            // Only BlueZ's own AVRCP device is on Bluetooth without an address.
            let headset = bus == 5 && address.is_empty();
            (is_control(&keys) || gamepad).then(|| Device {
                navigates: !headset && (gamepad || navigates(&keys)),
                node: dev.join(node),
                name: attribute(&info, "name"),
                id: DeviceId { vendor: hex(&attribute(&info, "id/vendor")), product: hex(&attribute(&info, "id/product")) },
                address,
                cec: bus == 0x1e,
                headset,
                gamepad,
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

/// Arrows, or media, navigation and power buttons, the board's own included; a mouse is not a control.
fn is_control(bitmap: &str) -> bool {
    let has = key_bits(bitmap);
    // Arrows; or power, play/pause, home page, back, play CD, OK.
    [103, 108, 105, 106].into_iter().all(&has) || [116, 164, 172, 158, 200, 352].into_iter().any(has)
}

/// Arrows, and one of Enter, keypad Enter, OK, Select.
fn navigates(bitmap: &str) -> bool {
    let has = key_bits(bitmap);
    [103, 108, 105, 106].into_iter().all(&has) && [28, 96, 352, 353].into_iter().any(has)
}

/// South button, and a D-pad or a stick to get around with.
fn is_gamepad(keys: &str, axes: &str) -> bool {
    let (key, axis) = (key_bits(keys), key_bits(axes));
    key(304) && ((544..548).all(&key) || [0, 1].into_iter().all(&axis) || [16, 17].into_iter().all(&axis))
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
        assert!(is_control(&bitmap(&[116])) && !navigates(&bitmap(&[116])), "power button of a board");
        assert!(!is_control(&bitmap(&[272, 273, 274])), "mouse");
        assert!(!is_control("0"));
        assert!(navigates(&bitmap(&[103, 108, 105, 106, 96])));
    }

    /// What BlueZ declares for any headset, `profiles/audio/avctp.c`.
    const AVRCP: [usize; 23] =
        [353, 103, 108, 105, 106, 139, 362, 364, 174, 28, 402, 403, 115, 114, 113, 200, 166, 201, 163, 165, 168, 208, 398];

    fn scanned(codes: &[usize], bus: &str, address: &str, axes: &[usize]) -> Vec<Device> {
        let root = folder(&format!("scan-{bus}-{address}-{codes:?}-{axes:?}").replace([' ', ':'], ""));
        let sys = root.join("sys");
        fake(&sys, "event0", "device\n", codes);
        let info = sys.join("event0/device");
        fs::write(info.join("id/bustype"), bus).unwrap();
        fs::write(info.join("uniq"), address).unwrap();
        fs::write(info.join("capabilities/abs"), bitmap(axes)).unwrap();
        let found = scan(&root.join("dev"), &sys);
        fs::remove_dir_all(root).unwrap();
        found
    }

    #[test]
    fn a_headset_is_not_a_way_to_get_around() {
        assert!(navigates(&bitmap(&AVRCP)), "BlueZ gives it arrows and OK");
        let headset = &scanned(&AVRCP, "0005", "", &[])[0];
        assert!(headset.headset && !headset.navigates);
        let remote = &scanned(&AVRCP, "0005", "aa:bb:cc:dd:ee:ff", &[])[0];
        assert!(!remote.headset && remote.navigates);
    }

    #[test]
    fn a_gamepad_is_a_control_over_a_cable() {
        let pad = &scanned(&[304, 305, 315], "0003", "", &[0, 1, 16, 17])[0];
        assert!(pad.gamepad && pad.navigates);
        assert!(scanned(&[304, 305], "0003", "", &[]).is_empty(), "nothing to get around with");
    }

    #[test]
    fn a_stick_presses_the_arrows_once_past_half_way() {
        assert_eq!([0, 100, 127, 200, 255].map(|v| tilt(v, (0, 255), 0)), [-1, 0, 0, 1, 1]);
        // Pressed past half, let go under a third.
        assert_eq!([180, 190].map(|v| tilt(v, (0, 255), 0)), [0, 0]);
        assert_eq!([180, 190, 160].map(|v| tilt(v, (0, 255), 1)), [1, 1, 0]);
        let pad = scanned(&[304, 305, 315], "0003", "", &[0, 1])[0].clone();
        let (tx, rx) = channel();
        let records: Vec<u8> = [(0, 20000), (0, 30000), (0, 0), (16, -1), (16, 0)].iter().flat_map(|&(a, v)| record(3, a, v)).collect();
        read(records.as_slice(), pad, RANGES, &RwLock::default(), &tx);
        drop(tx);
        let pressed: Vec<_> = rx
            .iter()
            .filter_map(|e| match e {
                Event::Button { key, action, .. } => Some((key, action)),
                _ => None,
            })
            .collect();
        use Action::{Press, Release};
        assert_eq!(pressed, [(Some(Key::Right), Press), (Some(Key::Right), Release), (Some(Key::Left), Press), (Some(Key::Left), Release)]);
    }

    #[test]
    fn a_held_direction_of_a_gamepad_repeats() {
        let (out, events) = channel();
        let tx = repeated(out);
        let button = |action| Event::Button {
            device: DeviceId { vendor: 1, product: 1 },
            code: 547,
            key: Some(Key::Right),
            action,
            headset: false,
            cec: false,
        };
        tx.send(button(Action::Press)).unwrap();
        thread::sleep(Duration::from_millis(750));
        tx.send(button(Action::Release)).unwrap();
        thread::sleep(Duration::from_millis(250));
        drop(tx);
        let all: Vec<_> = events.iter().collect();
        assert_eq!((all.first(), all.last()), (Some(&button(Action::Press)), Some(&button(Action::Release))));
        let repeats = &all[1..all.len() - 1];
        assert!((2..=5).contains(&repeats.len()) && repeats.iter().all(|e| *e == button(Action::Repeat)), "{repeats:?}");
    }

    #[test]
    fn a_direction_whose_release_is_lost_stops_repeating() {
        let (out, events) = channel();
        let tx = repeated_until(out, Duration::from_millis(600));
        let device = DeviceId { vendor: 1, product: 1 };
        tx.send(Event::Button { device, code: 547, key: Some(Key::Right), action: Action::Press, headset: false, cec: false }).unwrap();
        thread::sleep(Duration::from_millis(900));
        assert_eq!(events.try_iter().last(), Some(Event::Lost), "the app is told");
        thread::sleep(Duration::from_millis(400));
        assert_eq!(events.try_iter().count(), 0);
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
        for (kind, code, value) in [(4, 4, 7), (1, 403, 1), (0, 0, 0), (1, 403, 2), (1, 403, 0), (1, 240, 1)] {
            pipe.write_all(&record(kind, code, value)).unwrap();
        }
        let button = |code, key, action| Event::Button { device: id, code, key, action, headset: false, cec: false };
        assert_eq!(next(), button(403, Some(Key::Rewind), Action::Press));
        assert_eq!(next(), button(403, Some(Key::Rewind), Action::Repeat));
        assert_eq!(next(), button(403, Some(Key::Rewind), Action::Release));
        assert_eq!(next(), button(240, None, Action::Press));
        fs::remove_file(&node).unwrap();
        drop(pipe);
        assert_eq!(next(), button(240, None, Action::Release));
        assert!(matches!(next(), Event::Removed(_)));
        fs::remove_dir_all(root).unwrap();
    }
}
