//! HDMI-CEC through `/dev/cec*`: what the box tells the TV, and what it hears from it.
//! The kernel claims the address (`cec-ctl --playback`, see `fliks-cec@.service`).

use std::collections::HashSet;
#[cfg(target_os = "linux")]
use std::fs::{File, OpenOptions};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use fliks_core::focus::Key;
use serde::{Deserialize, Serialize};

const TV: u8 = 0;
/// A soundbar or an amplifier: it takes the volume when there is one.
const AUDIO: u8 = 5;
const BROADCAST: u8 = 15;

const GET_MENU_LANGUAGE: u8 = 0x91;
const SET_MENU_LANGUAGE: u8 = 0x32;
const GIVE_OSD_NAME: u8 = 0x46;
const SET_OSD_NAME: u8 = 0x47;
const DEVICE_VENDOR_ID: u8 = 0x87;
const GIVE_DEVICE_VENDOR_ID: u8 = 0x8c;

const FEATURE_ABORT: u8 = 0x00;
const IMAGE_VIEW_ON: u8 = 0x04;
const STANDBY: u8 = 0x36;
const KEY_PRESSED: u8 = 0x44;
const KEY_RELEASED: u8 = 0x45;
const ACTIVE_SOURCE: u8 = 0x82;
const SET_STREAM_PATH: u8 = 0x86;
const ROUTING_CHANGE: u8 = 0x80;
const ROUTING_INFORMATION: u8 = 0x81;
const REQUEST_ACTIVE_SOURCE: u8 = 0x85;
const MENU_REQUEST: u8 = 0x8d;
const MENU_STATUS: u8 = 0x8e;
const GIVE_POWER_STATUS: u8 = 0x8f;
const POWER_STATUS: u8 = 0x90;
const GIVE_AUDIO_STATUS: u8 = 0x71;
const AUDIO_STATUS: u8 = 0x7a;
const GIVE_SYSTEM_AUDIO_MODE_STATUS: u8 = 0x7d;
const SYSTEM_AUDIO_MODE_STATUS: u8 = 0x7e;
const INACTIVE_SOURCE: u8 = 0x9d;
/// Said to the box and needing no answer; anything else directed at it is turned down.
const TAKEN: [u8; 12] = [
    FEATURE_ABORT,
    STANDBY,
    SET_MENU_LANGUAGE,
    KEY_PRESSED,
    KEY_RELEASED,
    0x47,
    0x72,
    AUDIO_STATUS,
    SYSTEM_AUDIO_MODE_STATUS,
    POWER_STATUS,
    0x9e,
    0x84,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The TV goes to standby.
    Standby,
    /// The TV switched to the box's input.
    Selected,
    /// Another source took the screen from the box.
    Left,
    /// The TV asks who is on screen: it is on again, on whatever input.
    Asked,
    /// The language of the TV's menus, in ISO 639-2.
    Language([u8; 3]),
    /// Nobody took this volume button.
    Refused(Key),
    /// The TV or its amplifier took this volume button.
    Taken(Key),
}

/// The bus, so that a PC and the tests can stand in for the device.
pub trait Adapter: Send + Sync + 'static {
    /// The box's logical and physical addresses; `None` without a TV that speaks CEC.
    fn address(&self) -> Option<(u8, u16)>;
    /// True when the destination acknowledged the message.
    fn transmit(&self, message: &[u8]) -> bool;
    /// `transmit`, false too when the destination turns it down within a second.
    fn offer(&self, message: &[u8]) -> bool {
        self.transmit(message)
    }
    /// The first byte of the `reply` it answered with, within a second.
    fn ask(&self, message: &[u8], reply: u8) -> Option<u8>;
    /// Waits about a second for a message.
    fn receive(&self) -> Option<Vec<u8>>;
}

/// How to have a TV show its own channels: none is taken by every brand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tuner {
    /// The button that opens the guide of the TV's channels.
    Guide,
    /// The box says it has nothing to show.
    Released,
    /// The TV itself is named as what plays.
    Named,
    /// The button that picks digital terrestrial.
    Broadcast,
    ChannelUp,
}

impl Tuner {
    pub const ALL: [Self; 5] = [Self::Released, Self::Named, Self::Broadcast, Self::ChannelUp, Self::Guide];
}

enum Command {
    Wake,
    /// Says the box is what plays, without turning the TV on; `false` only if the TV showed it last.
    Claim(bool),
    Take,
    Off,
    Volume(Key),
    Tuner(Tuner, Sender<bool>),
}

/// A TV coming on may name another source before it shows the box.
const SETTLING: Duration = Duration::from_secs(10);

/// What the answers to the TV depend on.
#[derive(Default)]
struct State {
    asleep: AtomicBool,
    /// The TV shows the box's input.
    active: AtomicBool,
    /// A volume button is on its way: a held one must not queue up.
    volume: AtomicBool,
    /// When the box last took the screen, or the TV last showed a sign of life.
    claimed: Mutex<Option<Instant>>,
    /// The log lines already written about the TV.
    said: Mutex<HashSet<String>>,
}

impl State {
    /// Once each: a TV repeats itself. True when the line is new.
    fn note(&self, line: String) -> bool {
        let new = self.said.lock().unwrap_or_else(|e| e.into_inner()).insert(line.clone());
        if new {
            eprintln!("cec: {line}");
        }
        new
    }

    fn introduced(&self, message: &[u8]) {
        match message {
            [header, DEVICE_VENDOR_ID, a, b, c] => {
                self.note(format!("device {}: brand {a:02x}{b:02x}{c:02x}", header >> 4));
            }
            [header, SET_OSD_NAME, name @ ..] => {
                self.note(format!("device {}: name {:?}", header >> 4, String::from_utf8_lossy(name)));
            }
            _ => {}
        }
    }

    fn claiming(&self) {
        *self.claimed.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    fn settled(&self) -> bool {
        self.claimed.lock().unwrap_or_else(|e| e.into_inner()).is_none_or(|at| at.elapsed() >= SETTLING)
    }

    /// Follows what is on screen; true when another source has just taken it from the box.
    fn heard(&self, message: &[u8], own: u8, physical: u16) -> bool {
        let Some((&header, rest)) = message.split_first() else { return false };
        let from = header >> 4;
        if from == own {
            return false;
        }
        match switched(message, physical) {
            Some(true) => {
                // A slow TV shows the box long after it was asked to.
                self.claiming();
                self.active.store(true, Ordering::SeqCst);
            }
            Some(false) => return self.active.swap(false, Ordering::SeqCst) && self.settled(),
            None if rest == [REQUEST_ACTIVE_SOURCE] => self.claiming(),
            None => {}
        }
        false
    }
}

/// Sends happen on a thread: the bus is slow.
#[derive(Clone)]
pub struct Cec(Sender<Command>, Arc<State>);

impl Cec {
    /// Turns the TV on and takes its input.
    pub fn wake(&self) {
        let _ = self.0.send(Command::Wake);
    }

    /// Takes the input of a TV that is already on; one that is off stays off.
    pub fn claim(&self) {
        let _ = self.0.send(Command::Claim(true));
    }

    /// `claim` for a button: a TV without CEC is not waited for, which would hold the volume buttons back.
    pub fn take(&self) {
        let _ = self.0.send(Command::Take);
    }

    /// Answers a "who is on screen?" heard while asleep.
    pub fn answer(&self) {
        let _ = self.0.send(Command::Claim(false));
    }

    /// Turns the TV off, only if it shows the box.
    pub fn off(&self) {
        let _ = self.0.send(Command::Off);
    }

    /// Dropped while the previous one is still being sent.
    pub fn volume(&self, key: Key) {
        if !self.1.volume.swap(true, Ordering::SeqCst) {
            let _ = self.0.send(Command::Volume(key));
        }
    }

    /// Has the TV show its own channels, waiting for it; false when it turned that down.
    pub fn tuner(&self, way: Tuner) -> bool {
        let (answer, sent) = channel();
        let _ = self.0.send(Command::Tuner(way, answer));
        sent.recv().unwrap_or(false)
    }

    pub fn set_asleep(&self, asleep: bool) {
        self.1.asleep.store(asleep, Ordering::SeqCst);
    }
}

pub fn start(adapter: Arc<dyn Adapter>) -> (Cec, Receiver<Event>) {
    let (commands, todo) = channel();
    let (events, heard) = channel();
    let state = Arc::new(State::default());
    let (bus, refused, shared) = (adapter.clone(), events.clone(), state.clone());
    thread::spawn(move || {
        // Who said it takes the volume buttons.
        let mut takes = None;
        for command in todo {
            match command {
                Command::Claim(anyway) => {
                    shared.claiming();
                    if anyway {
                        wait(bus.as_ref());
                    }
                    if anyway || shared.active.load(Ordering::SeqCst) {
                        claim(bus.as_ref());
                        introduce(bus.as_ref());
                        shared.active.store(true, Ordering::SeqCst);
                    }
                }
                Command::Take => take(bus.as_ref(), &shared),
                Command::Off => {
                    if shared.active.load(Ordering::SeqCst) {
                        off(bus.as_ref());
                    }
                }
                Command::Wake => {
                    shared.claiming();
                    wait(bus.as_ref());
                    if !wake(bus.as_ref()) {
                        shared.note("no answer to the wake".into());
                    }
                    introduce(bus.as_ref());
                    shared.claiming();
                    shared.active.store(true, Ordering::SeqCst);
                    takes = None;
                }
                Command::Tuner(way, answer) => {
                    let sent = tuner(bus.as_ref(), way);
                    // Not every TV says that it left the box.
                    if sent {
                        shared.active.store(false, Ordering::SeqCst);
                        let _ = refused.send(Event::Left);
                    }
                    let _ = answer.send(sent);
                }
                Command::Volume(key) => {
                    let taken = volume(bus.as_ref(), &mut takes, key);
                    shared.volume.store(false, Ordering::SeqCst);
                    let to = match takes {
                        Some(TV) => "the TV",
                        Some(_) => "the amplifier",
                        None => "nobody",
                    };
                    shared.note(format!("volume buttons go to {to}"));
                    let said = if taken { Event::Taken(key) } else { Event::Refused(key) };
                    if refused.send(said).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let shared = state.clone();
    thread::spawn(move || {
        loop {
            let Some(message) = adapter.receive() else { continue };
            let Some((own, physical)) = adapter.address() else { continue };
            shared.introduced(&message);
            if shared.heard(&message, own, physical) && events.send(Event::Left).is_err() {
                return;
            }
            if let Some(answer) = answer(&message, own, physical, &shared) {
                adapter.transmit(&answer);
            }
            if let Some(event) = event(&message, physical)
                && events.send(event).is_err()
            {
                return;
            }
        }
    });
    (Cec(commands, state), heard)
}

/// Right after the cable or the TV comes back, the address takes a moment.
fn wait(bus: &dyn Adapter) {
    for _ in 0..5 {
        if bus.address().is_some() {
            break;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

/// False when no TV acknowledged.
fn wake(bus: &dyn Adapter) -> bool {
    let Some((own, _)) = bus.address() else { return false };
    let answered = bus.transmit(&[own << 4 | TV, IMAGE_VIEW_ON]);
    claim(bus);
    answered
}

/// The answers are logged as they come.
fn introduce(bus: &dyn Adapter) {
    let Some((own, _)) = bus.address() else { return };
    for question in [GIVE_DEVICE_VENDOR_ID, GIVE_OSD_NAME, GET_MENU_LANGUAGE] {
        bus.transmit(&[own << 4 | TV, question]);
    }
}

fn off(bus: &dyn Adapter) {
    let Some((own, _)) = bus.address() else { return };
    bus.transmit(&[own << 4 | TV, STANDBY]);
}

fn claim(bus: &dyn Adapter) {
    let Some((own, physical)) = bus.address() else { return };
    let [high, low] = physical.to_be_bytes();
    bus.transmit(&[own << 4 | BROADCAST, ACTIVE_SOURCE, high, low]);
}

fn take(bus: &dyn Adapter, state: &State) {
    if bus.address().is_none() {
        return;
    }
    // On screen already, leaving the box must still be noticed.
    if !state.active.swap(true, Ordering::SeqCst) {
        state.claiming();
    }
    // Even then: not every TV says that it left the box.
    claim(bus);
}

fn tuner(bus: &dyn Adapter, way: Tuner) -> bool {
    let Some((own, physical)) = bus.address() else { return false };
    let [high, low] = physical.to_be_bytes();
    let tv = own << 4 | TV;
    let press = |button: &[u8]| {
        let taken = bus.transmit(&[&[tv, KEY_PRESSED], button].concat());
        if taken {
            bus.transmit(&[tv, KEY_RELEASED]);
        }
        taken
    };
    match way {
        Tuner::Guide => press(&[0x53]),
        Tuner::Released => bus.offer(&[tv, INACTIVE_SOURCE, high, low]),
        Tuner::Named => bus.transmit(&[own << 4 | BROADCAST, ACTIVE_SOURCE, 0, 0]),
        Tuner::Broadcast => press(&[0x56, 0x60]),
        Tuner::ChannelUp => press(&[0x30]),
    }
}

fn volume(bus: &dyn Adapter, takes: &mut Option<u8>, key: Key) -> bool {
    let code = match key {
        Key::VolumeUp => 0x41,
        Key::VolumeDown => 0x42,
        Key::Mute => 0x43,
        _ => return false,
    };
    let Some((own, _)) = bus.address() else { return false };
    if takes.is_none() {
        *takes = taker(bus, own);
    }
    let Some(to) = *takes else { return false };
    let taken = bus.transmit(&[own << 4 | to, KEY_PRESSED, code]);
    if taken {
        bus.transmit(&[own << 4 | to, KEY_RELEASED]);
    } else {
        *takes = None;
    }
    taken
}

/// Who the volume buttons are for.
fn taker(bus: &dyn Adapter, own: u8) -> Option<u8> {
    // Many TVs ignore the buttons without a word: only who reports its level gets them.
    let reports = |to: &u8| bus.ask(&[own << 4 | to, GIVE_AUDIO_STATUS], AUDIO_STATUS).is_some();
    // Some soundbars never report theirs, but say that the sound comes out of them.
    match bus.ask(&[own << 4 | AUDIO, GIVE_SYSTEM_AUDIO_MODE_STATUS], SYSTEM_AUDIO_MODE_STATUS) {
        Some(1) => Some(AUDIO),
        Some(_) => Some(TV).filter(reports),
        None => [AUDIO, TV].into_iter().find(reports),
    }
}

/// Whether the TV shows the box after this message; `None` when it says nothing about it.
fn switched(message: &[u8], physical: u16) -> Option<bool> {
    let (to, routed) = match *message {
        [_, ACTIVE_SOURCE | SET_STREAM_PATH, high, low] => ([high, low], false),
        [_, ROUTING_CHANGE, _, _, high, low] | [_, ROUTING_INFORMATION, high, low] => ([high, low], true),
        _ => return None,
    };
    let to = u16::from_be_bytes(to);
    // Routed to what the box hangs on, an amplifier say: which of its inputs is not said yet.
    if routed && above(to, physical) {
        return None;
    }
    Some(to == physical)
}

/// Whether `to` is a switch between the TV and the box.
fn above(to: u16, physical: u16) -> bool {
    let mask = (0..4).map(|n| 0xf000 >> (4 * n)).take_while(|m| to & m != 0).fold(0, |all, m| all | m);
    to != 0 && to != physical && physical & mask == to
}

fn answer(message: &[u8], own: u8, physical: u16, state: &State) -> Option<Vec<u8>> {
    let (&header, rest) = message.split_first()?;
    let (from, to, opcode) = (header >> 4, header & 0x0f, *rest.first()?);
    let asleep = state.asleep.load(Ordering::SeqCst);
    if to == BROADCAST {
        let [high, low] = physical.to_be_bytes();
        return (opcode == REQUEST_ACTIVE_SOURCE && !asleep && state.active.load(Ordering::SeqCst))
            .then(|| vec![own << 4 | BROADCAST, ACTIVE_SOURCE, high, low]);
    }
    let reply = |body: &[u8]| Some([&[own << 4 | from], body].concat());
    match opcode {
        _ if to != own => None,
        GIVE_POWER_STATUS => reply(&[POWER_STATUS, u8::from(asleep)]),
        MENU_REQUEST => reply(&[MENU_STATUS, 0]),
        opcode if TAKEN.contains(&opcode) => None,
        opcode => {
            state.note(format!("unknown message {opcode:#04x} from {from}"));
            // "Unrecognized opcode".
            reply(&[FEATURE_ABORT, opcode, 0])
        }
    }
}

fn event(message: &[u8], physical: u16) -> Option<Event> {
    match *message {
        [header, STANDBY] if header >> 4 == TV => Some(Event::Standby),
        [header, REQUEST_ACTIVE_SOURCE] if header >> 4 == TV => Some(Event::Asked),
        [header, SET_MENU_LANGUAGE, a, b, c] if header >> 4 == TV => Some(Event::Language([a, b, c])),
        _ if message.get(1) != Some(&ACTIVE_SOURCE) && switched(message, physical) == Some(true) => Some(Event::Selected),
        _ => None,
    }
}

/// `struct cec_msg` of `linux/cec.h`.
#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Default)]
struct Msg {
    tx_ts: u64,
    rx_ts: u64,
    len: u32,
    timeout: u32,
    sequence: u32,
    flags: u32,
    msg: [u8; 16],
    reply: u8,
    rx_status: u8,
    tx_status: u8,
    errors: [u8; 4],
}

#[cfg(target_os = "linux")]
const fn ioc(direction: u32, number: u32, size: usize) -> libc::Ioctl {
    (direction << 30 | (size as u32) << 16 | (b'a' as u32) << 8 | number) as libc::Ioctl
}

#[cfg(target_os = "linux")]
const G_PHYS_ADDR: libc::Ioctl = ioc(2, 1, 2);
/// `struct cec_log_addrs` is 92 bytes: four addresses, then their mask.
#[cfg(target_os = "linux")]
const G_LOG_ADDRS: libc::Ioctl = ioc(2, 3, 92);
#[cfg(target_os = "linux")]
const TRANSMIT: libc::Ioctl = ioc(3, 5, size_of::<Msg>());
#[cfg(target_os = "linux")]
const RECEIVE: libc::Ioctl = ioc(3, 6, size_of::<Msg>());
#[cfg(target_os = "linux")]
const S_MODE: libc::Ioctl = ioc(1, 9, 4);
/// Initiator, and a follower among others.
const MODE: u32 = 0x11;
const TX_OK: u8 = 1;
const RX_OK: u8 = 1;
const RX_FEATURE_ABORT: u8 = 4;
/// The longest a TV takes to answer.
const REPLY_MS: u32 = 1000;

/// Whether this machine can speak to a TV at all, be one plugged in or not.
pub fn present() -> bool {
    (0..4).any(|n| std::path::Path::new(&format!("/dev/cec{n}")).exists())
}

/// The first `/dev/cec*` whose cable leads to a TV; the Pi 4 has one per HDMI port.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct Device(Mutex<Option<Arc<File>>>);

/// # Safety: `value` must be what `request` expects.
#[cfg(target_os = "linux")]
unsafe fn ioctl<T>(file: &File, request: libc::Ioctl, value: &mut T) -> bool {
    // SAFETY: the caller's.
    unsafe { libc::ioctl(file.as_raw_fd(), request, std::ptr::from_mut(value)) == 0 }
}

#[cfg(target_os = "linux")]
fn physical(file: &File) -> Option<u16> {
    let mut address = 0xffff_u16;
    // SAFETY: the request writes one u16.
    let read = unsafe { ioctl(file, G_PHYS_ADDR, &mut address) };
    (read && address != 0xffff).then_some(address)
}

#[cfg(target_os = "linux")]
impl Device {
    fn open(&self) -> Option<Arc<File>> {
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if held.as_deref().and_then(physical).is_none() {
            *held = (0..4).find_map(|n| {
                let file = OpenOptions::new().read(true).write(true).open(format!("/dev/cec{n}")).ok()?;
                physical(&file)?;
                let mut mode = MODE;
                // SAFETY: the request reads one u32.
                unsafe { ioctl(&file, S_MODE, &mut mode) }.then(|| Arc::new(file))
            });
        }
        held.clone()
    }
}

#[cfg(target_os = "linux")]
impl Device {
    /// Waits for `reply` unless `timeout` is 0.
    fn send(&self, message: &[u8], reply: u8, timeout: u32) -> Option<Msg> {
        let file = self.open()?;
        let mut msg = Msg { len: message.len() as u32, timeout, reply, ..Msg::default() };
        msg.msg[..message.len()].copy_from_slice(message);
        // SAFETY: the request's own struct.
        unsafe { ioctl(&file, TRANSMIT, &mut msg) }.then_some(msg)
    }
}

#[cfg(target_os = "linux")]
impl Adapter for Device {
    fn address(&self) -> Option<(u8, u16)> {
        let file = self.open()?;
        let mut claimed = [0u32; 23];
        // SAFETY: 92 aligned bytes, the size in the request.
        if !unsafe { ioctl(&file, G_LOG_ADDRS, &mut claimed) } {
            return None;
        }
        let bytes = claimed[0].to_ne_bytes();
        let mask = claimed[1].to_ne_bytes();
        let claimed = u16::from_ne_bytes([mask[0], mask[1]]) != 0;
        Some((claimed.then_some(bytes[0])?, physical(&file)?))
    }

    fn transmit(&self, message: &[u8]) -> bool {
        self.send(message, 0, 0).is_some_and(|msg| msg.tx_status & TX_OK != 0)
    }

    fn offer(&self, message: &[u8]) -> bool {
        let sent = self.send(message, FEATURE_ABORT, REPLY_MS);
        sent.is_some_and(|msg| msg.tx_status & TX_OK != 0 && msg.rx_status & RX_FEATURE_ABORT == 0)
    }

    fn ask(&self, message: &[u8], reply: u8) -> Option<u8> {
        self.send(message, reply, REPLY_MS).filter(|msg| msg.rx_status & (RX_OK | RX_FEATURE_ABORT) == RX_OK).map(|msg| msg.msg[2])
    }

    fn receive(&self) -> Option<Vec<u8>> {
        let Some(file) = self.open() else {
            thread::sleep(Duration::from_secs(1));
            return None;
        };
        let mut msg = Msg { timeout: 1000, ..Msg::default() };
        // SAFETY: the request's own struct.
        if unsafe { ioctl(&file, RECEIVE, &mut msg) } {
            return msg.msg.get(..msg.len as usize).map(<[u8]>::to_vec);
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::ETIMEDOUT) {
            *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
            thread::sleep(Duration::from_secs(1));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes what is sent to the addresses in `takes`.
    #[derive(Default)]
    struct Bus {
        sent: Mutex<Vec<Vec<u8>>>,
        takes: Vec<u8>,
        /// What the soundbar says of the sound; it then never reports its level.
        plays: Option<u8>,
    }

    impl Adapter for Bus {
        fn address(&self) -> Option<(u8, u16)> {
            Some((4, 0x2000))
        }

        fn transmit(&self, message: &[u8]) -> bool {
            self.sent.lock().unwrap().push(message.to_vec());
            self.takes.contains(&(message[0] & 0x0f))
        }

        fn ask(&self, message: &[u8], reply: u8) -> Option<u8> {
            let taken = self.transmit(message);
            let bar = message[0] & 0x0f == AUDIO;
            if reply == SYSTEM_AUDIO_MODE_STATUS { self.plays } else { (taken && !(bar && self.plays.is_some())).then_some(30) }
        }

        fn receive(&self) -> Option<Vec<u8>> {
            None
        }
    }

    #[test]
    fn waking_turns_the_tv_on_and_takes_the_input() {
        let bus = Bus::default();
        wake(&bus);
        assert_eq!(*bus.sent.lock().unwrap(), [vec![0x40, 0x04], vec![0x4f, 0x82, 0x20, 0x00]]);
        bus.sent.lock().unwrap().clear();
        off(&bus);
        assert_eq!(*bus.sent.lock().unwrap(), [vec![0x40, 0x36]]);
    }

    #[test]
    fn each_way_to_the_channels_says_its_own_thing() {
        let sent = |way, takes: &[u8]| {
            let bus = Bus { takes: takes.to_vec(), ..Bus::default() };
            (tuner(&bus, way), bus.sent.into_inner().unwrap())
        };
        assert_eq!(sent(Tuner::Guide, &[TV]), (true, vec![vec![0x40, 0x44, 0x53], vec![0x40, 0x45]]));
        assert_eq!(sent(Tuner::Released, &[TV]), (true, vec![vec![0x40, 0x9d, 0x20, 0x00]]));
        assert_eq!(sent(Tuner::Named, &[BROADCAST]), (true, vec![vec![0x4f, 0x82, 0x00, 0x00]]));
        assert_eq!(sent(Tuner::Broadcast, &[TV]), (true, vec![vec![0x40, 0x44, 0x56, 0x60], vec![0x40, 0x45]]));
        assert_eq!(sent(Tuner::ChannelUp, &[]), (false, vec![vec![0x40, 0x44, 0x30]]));
    }

    #[test]
    fn showing_the_channels_leaves_the_box() {
        let (cec, heard) = start(Arc::new(Bus { takes: vec![TV], ..Bus::default() }));
        cec.take();
        assert!(cec.tuner(Tuner::Released));
        assert!(!cec.1.active.load(Ordering::SeqCst));
        assert_eq!(heard.recv_timeout(Duration::from_secs(5)), Ok(Event::Left));
        assert!(!cec.tuner(Tuner::Named), "nobody took it");
    }

    #[test]
    fn taking_the_screen_settles_only_when_it_was_elsewhere() {
        let (bus, state) = (Bus::default(), State::default());
        take(&bus, &state);
        assert!(state.active.load(Ordering::SeqCst) && !state.settled());
        *state.claimed.lock().unwrap() = None;
        take(&bus, &state);
        assert!(state.settled());
        assert_eq!(*bus.sent.lock().unwrap(), vec![vec![0x4f, 0x82, 0x20, 0x00]; 2]);
    }

    #[test]
    fn volume_goes_to_who_reports_its_level_and_says_when_nobody_does() {
        let tv = Bus { takes: vec![TV], ..Bus::default() };
        let mut takes = None;
        assert!(volume(&tv, &mut takes, Key::VolumeUp));
        assert!(volume(&tv, &mut takes, Key::VolumeUp));
        let (press, release) = (vec![0x40, 0x44, 0x41], vec![0x40, 0x45]);
        assert_eq!(
            *tv.sent.lock().unwrap(),
            [vec![0x45, 0x7d], vec![0x45, 0x71], vec![0x40, 0x71], press.clone(), release.clone(), press, release]
        );
        let bar = Bus { takes: vec![AUDIO, TV], ..Bus::default() };
        assert!(volume(&bar, &mut None, Key::Mute));
        assert_eq!(*bar.sent.lock().unwrap(), [vec![0x45, 0x7d], vec![0x45, 0x71], vec![0x45, 0x44, 0x43], vec![0x45, 0x45]]);
        assert!(!volume(&Bus::default(), &mut None, Key::VolumeDown));
    }

    #[test]
    fn volume_goes_to_a_soundbar_that_plays_even_if_it_hides_its_level() {
        let to = |plays, takes: &[u8]| taker(&Bus { plays: Some(plays), takes: takes.to_vec(), ..Bus::default() }, 4);
        assert_eq!(to(1, &[AUDIO]), Some(AUDIO));
        assert_eq!(to(0, &[AUDIO, TV]), Some(TV), "the TV plays through its own speakers");
        assert_eq!(to(0, &[AUDIO]), None);
    }

    #[test]
    fn what_the_tv_does_reaches_the_app() {
        assert_eq!(event(&[0x0f, 0x36], 0x2000), Some(Event::Standby));
        assert_eq!(event(&[0x04, 0x36], 0x2000), Some(Event::Standby));
        assert_eq!(event(&[0x5f, 0x36], 0x2000), None, "the soundbar");
        assert_eq!(event(&[0x0f, 0x86, 0x20, 0x00], 0x2000), Some(Event::Selected));
        assert_eq!(event(&[0x0f, 0x80, 0x10, 0x00, 0x20, 0x00], 0x2000), Some(Event::Selected));
        assert_eq!(event(&[0x0f, 0x86, 0x10, 0x00], 0x2000), None, "another input");
        assert_eq!(event(&[0x0f, 0x85], 0x2000), Some(Event::Asked));
        assert_eq!(event(&[0x0f, 0x32, b'f', b'r', b'e'], 0x2000), Some(Event::Language(*b"fre")));
        assert_eq!(event(&[0x0f, 0x82, 0x20, 0x00], 0x2000), None);
    }

    #[test]
    fn only_a_clear_move_to_another_source_leaves_the_box() {
        let now_on = |message: &[u8]| switched(message, 0x2100);
        assert_eq!(now_on(&[0x0f, 0x86, 0x10, 0x00]), Some(false));
        assert_eq!(now_on(&[0x0f, 0x80, 0x21, 0x00, 0x00, 0x00]), Some(false), "the TV's own tuner");
        assert_eq!(now_on(&[0x0f, 0x80, 0x10, 0x00, 0x20, 0x00]), None, "the amplifier the box is on");
        assert_eq!(now_on(&[0x0f, 0x36]), None, "standby says nothing about it");
        assert_eq!(now_on(&[0x5f, 0x81, 0x21, 0x00]), Some(true), "behind the amplifier");
        assert_eq!(now_on(&[0x5f, 0x81, 0x22, 0x00]), Some(false));

        let state = State::default();
        let heard = |message: &[u8]| state.heard(message, 4, 0x2100);
        let elsewhere = [0x0f, 0x86, 0x10, 0x00];
        assert!(!heard(&elsewhere), "it was elsewhere already");
        state.active.store(true, Ordering::SeqCst);
        assert!(!heard(&[0x4f, 0x82, 0x10, 0x00]), "the box's own message");
        assert!(heard(&elsewhere));
        assert!(!heard(&[0x0f, 0x86, 0x21, 0x00]), "back");
        assert!(!heard(&elsewhere), "the TV has just shown the box: it is settling");
    }

    #[test]
    fn the_tv_gets_its_answers() {
        let state = State::default();
        let said = |message: &[u8]| answer(message, 4, 0x2000, &state);
        assert_eq!(said(&[0x04, 0x8f]), Some(vec![0x40, 0x90, 0]));
        assert_eq!(said(&[0x04, 0x8d, 0x02]), Some(vec![0x40, 0x8e, 0]));
        assert_eq!(said(&[0x04, 0x99]), Some(vec![0x40, 0x00, 0x99, 0]));
        assert_eq!(said(&[0x04, 0x44, 0x41]), None, "a button");
        assert_eq!(said(&[0x04]), None, "a poll");
        assert_eq!(said(&[0x0f, 0x85]), None, "the TV is elsewhere");
        state.active.store(true, Ordering::SeqCst);
        assert_eq!(said(&[0x0f, 0x85]), Some(vec![0x4f, 0x82, 0x20, 0x00]));
        state.asleep.store(true, Ordering::SeqCst);
        assert_eq!(said(&[0x0f, 0x85]), None);
        assert_eq!(said(&[0x04, 0x8f]), Some(vec![0x40, 0x90, 1]));
    }

    #[test]
    fn what_the_tv_says_is_logged_once() {
        let state = State::default();
        for _ in 0..2 {
            answer(&[0x04, 0x99], 4, 0x2000, &state);
            state.introduced(&[0x0f, 0x87, 0x00, 0x00, 0xf0]);
            state.introduced(&[0x04, 0x47, b'T', b'V']);
        }
        let mut said: Vec<_> = state.said.lock().unwrap().iter().cloned().collect();
        said.sort();
        assert_eq!(said, ["device 0: brand 0000f0", "device 0: name \"TV\"", "unknown message 0x99 from 0"]);
        assert!(!state.note("unknown message 0x99 from 0".into()), "not written again");
        assert!(state.note("another".into()));
    }

    #[test]
    fn the_structures_have_the_sizes_of_the_kernel() {
        assert_eq!(size_of::<Msg>(), 56);
        assert_eq!([G_PHYS_ADDR, G_LOG_ADDRS, TRANSMIT, S_MODE].map(|n| n as u32), [0x8002_6101, 0x805c_6103, 0xc038_6105, 0x4004_6109]);
    }
}
