//! Where the sound goes: the TV over HDMI, a USB card, or a Bluetooth headset through BlueALSA.

use std::collections::BTreeMap;
use std::fs;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde::{Deserialize, Serialize};
/// The system bus, where BlueALSA is.
#[cfg(target_os = "linux")]
pub use zbus::blocking::Connection;
#[cfg(target_os = "linux")]
use zbus::blocking::connection::Builder;

#[cfg(target_os = "linux")]
use crate::bus::{self, Objects, prop};

/// What BlueALSA says as headsets come and go.
pub type Changes = Receiver<()>;

const UNHEARD_VOLUME: u8 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tv,
    Usb,
    Headset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub id: String,
    pub kind: Kind,
    /// Empty for the TV, which the UI names.
    pub name: String,
    /// mpv's `audio-device`.
    pub device: String,
    /// The one that carries `formats` untouched; empty when there is none.
    pub passthrough_device: String,
    /// PCM channels it takes; stereo when it does not say.
    pub channels: u8,
    /// What it decodes itself, as mpv's `audio-spdif` names them.
    pub formats: Vec<&'static str>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channels {
    #[default]
    Auto,
    Stereo,
    Surround,
}

/// What the user chose.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// Never a headset: one wins by connecting.
    pub output: Option<String>,
    /// That one was picked while a headset was there.
    pub over_headset: bool,
    /// Percent, by output.
    pub volumes: BTreeMap<String, u8>,
    pub channels: Channels,
    pub passthrough: bool,
    /// Milliseconds the sound is held back, by output; negative brings it forward.
    pub delays: BTreeMap<String, i32>,
    /// Loud sounds are lowered.
    pub night: bool,
    pub voices: bool,
    /// The same loudness from one title to the next.
    pub level: bool,
}

/// What mpv is told.
#[derive(Debug, PartialEq)]
pub struct Mix {
    pub device: String,
    pub channels: &'static str,
    pub spdif: String,
    /// Seconds, mpv's `audio-delay`.
    pub delay: f64,
    /// mpv's `af`.
    pub filters: String,
}

/// What one press moves the delay by, in milliseconds.
pub const DELAY_STEP: i32 = 25;
const DELAY_MOST: i32 = 1000;

/// FFmpeg's filters for the comfort choices, in the order the sound goes through them.
// ponytail: fixed settings, to tune by ear; `loudnorm` would even it out better but costs far more.
fn filters(choice: &Choice, stereo: bool) -> String {
    let chain: Vec<&str> = [
        choice.level.then_some("dynaudnorm=f=250:g=7"),
        // Lowered first, so that the raised voices do not clip.
        choice.voices.then_some("volume=-3dB,equalizer=f=2500:t=o:w=1.6:g=5"),
        choice.night.then_some("acompressor=threshold=-24dB:ratio=4:attack=15:release=300:makeup=4dB"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if chain.is_empty() {
        return String::new();
    }
    // Folded down first: six raised channels clip when mpv mixes them.
    let fold = if stereo { "aformat=channel_layouts=stereo," } else { "" };
    format!("lavfi=[{fold}{}]", chain.join(","))
}

/// What a new list of outputs did.
#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    Same,
    Changed,
    /// The headset in use is gone.
    HeadsetLost,
}

/// The outputs there are, and the one in use.
#[derive(Default)]
pub struct Sound {
    outputs: Vec<Output>,
    current: String,
}

impl Sound {
    pub fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    pub fn current(&self) -> Option<&Output> {
        self.outputs.iter().find(|o| o.id == self.current)
    }

    /// Takes in what is there now.
    /// A headset that connects takes over, and gives back what was chosen when it leaves.
    pub fn update(&mut self, outputs: Vec<Output>, choice: &Choice) -> Update {
        if outputs == self.outputs {
            return Update::Same;
        }
        let find = |id: &str| outputs.iter().find(|o| o.id == id);
        let saved = choice.output.as_deref().and_then(find);
        // ponytail: a headset already there when the app starts does not undo a pick made over one.
        let held = self.outputs.is_empty() && choice.over_headset && saved.is_some();
        let new = outputs.iter().find(|o| o.kind == Kind::Headset && !self.outputs.iter().any(|old| old.id == o.id));
        let next = new
            .filter(|_| !held)
            .or_else(|| find(&self.current).filter(|o| o.kind == Kind::Headset))
            .or(saved)
            .or_else(|| find(&self.current))
            .or_else(|| outputs.first());
        let lost = self.current().is_some_and(|o| o.kind == Kind::Headset && find(&o.id).is_none());
        self.current = next.map(|o| o.id.clone()).unwrap_or_default();
        self.outputs = outputs;
        if lost { Update::HeadsetLost } else { Update::Changed }
    }

    pub fn pick(&mut self, id: &str, choice: &mut Choice) {
        let Some(output) = self.outputs.iter().find(|o| o.id == id) else { return };
        if output.kind != Kind::Headset {
            choice.output = Some(id.into());
        }
        choice.over_headset = output.kind != Kind::Headset && self.outputs.iter().any(|o| o.kind == Kind::Headset);
        self.current = id.into();
    }

    /// The level of the output in use, in percent.
    pub fn volume(&self, choice: &Choice) -> u8 {
        choice.volumes.get(&self.current).map_or(UNHEARD_VOLUME, |&v| v.min(100))
    }

    /// The one level kept before there was one per output was the TV's.
    pub fn adopt_volume(&self, before: &mut Option<u8>, choice: &mut Choice) {
        if self.current().is_some_and(|o| o.kind == Kind::Tv)
            && let Some(level) = before.take()
        {
            choice.volumes.entry(self.current.clone()).or_insert(level);
        }
    }

    pub fn set_volume(&self, level: u8, choice: &mut Choice) {
        choice.volumes.insert(self.current.clone(), level);
    }

    pub fn surround(&self) -> bool {
        self.current().is_some_and(|o| o.channels >= 6)
    }

    /// Whether the output in use decodes something itself.
    pub fn passes_through(&self) -> bool {
        self.current().is_some_and(|o| !o.formats.is_empty() && !o.passthrough_device.is_empty())
    }

    /// The delay of the output in use, in milliseconds.
    pub fn delay(&self, choice: &Choice) -> i32 {
        choice.delays.get(&self.current).copied().unwrap_or(0)
    }

    /// Moves it by `steps` of 25 ms.
    pub fn shift_delay(&self, steps: i32, choice: &mut Choice) {
        let delay = (self.delay(choice) + steps * DELAY_STEP).clamp(-DELAY_MOST, DELAY_MOST);
        if delay == 0 {
            choice.delays.remove(&self.current);
        } else {
            choice.delays.insert(self.current.clone(), delay);
        }
    }

    pub fn mix(&self, choice: &Choice) -> Option<Mix> {
        let output = self.current()?;
        let spdif = if choice.passthrough && self.passes_through() { output.formats.join(",") } else { String::new() };
        let channels = match (choice.channels, output.channels) {
            (Channels::Auto, 8..) => "7.1,5.1,stereo",
            (Channels::Auto | Channels::Surround, 6..) => "5.1,stereo",
            _ => "stereo",
        };
        let device = if spdif.is_empty() { &output.device } else { &output.passthrough_device };
        // mpv drops them by itself on a compressed stream, and keeps them on what the box decodes.
        let filters = filters(choice, channels == "stereo");
        let delay = f64::from(self.delay(choice)) / 1000.0;
        Some(Mix { device: device.clone(), channels, spdif, delay, filters })
    }
}

/// A stuck daemon never stalls a read for long.
#[cfg(target_os = "linux")]
pub fn bus() -> Option<Connection> {
    Builder::system().ok()?.method_timeout(Duration::from_secs(5)).build().ok()
}

#[cfg(target_os = "linux")]
pub fn changes(bus: &Connection) -> Option<Changes> {
    bus::signals(bus, "org.bluealsa", drop).ok()
}

/// The outputs of a box. `hdmi` is the port the screen is on, from 1; `bus` the system bus.
#[cfg(target_os = "linux")]
pub fn list(hdmi: Option<u32>, bus: Option<&Connection>) -> Vec<Output> {
    let cards = fs::read_to_string("/proc/asound/cards").unwrap_or_default();
    let tv = pc_tv(&cards).or_else(|| hdmi.and_then(|port| tv(port, &cards)));
    let mut usb = usb_cards(&cards);
    // A microphone alone is a card too.
    usb.retain(|o| fs::exists(format!("/proc/asound/{}/pcm0p", &o.id["usb:".len()..])).unwrap_or(false));
    for output in &mut usb {
        let stream = fs::read_to_string(format!("/proc/asound/{}/stream0", &output.id["usb:".len()..]));
        output.channels = stream_channels(&stream.unwrap_or_default());
    }
    let headsets = bus.map(headsets).unwrap_or_default();
    tv.into_iter().chain(usb).chain(headsets).collect()
}

/// Number, id and driver of each line of `/proc/asound/cards`, with its name.
fn cards(listing: &str) -> impl Iterator<Item = (&str, &str)> {
    listing.lines().filter_map(|line| {
        let (head, name) = line.split_once("]: ")?;
        Some((head.split_once('[')?.1.trim(), name.trim()))
    })
}

/// The card of the HDMI port the screen is on: they are named in the order of the ports.
fn hdmi_card(port: u32, listing: &str) -> Option<&str> {
    // A USB capture stick may say HDMI too.
    let is_hdmi =
        |(id, name): &(&str, &str)| !name.starts_with("USB-Audio") && format!("{id} {name}").to_ascii_lowercase().contains("hdmi");
    let mut hdmi: Vec<&str> = cards(listing).filter(is_hdmi).map(|(id, _)| id).collect();
    hdmi.sort_unstable();
    // A board with one port has one card.
    hdmi.get(port.saturating_sub(1) as usize).or(hdmi.first()).copied()
}

fn tv(port: u32, listing: &str) -> Option<Output> {
    let card = hdmi_card(port, listing)?;
    let told = fs::read_to_string(format!("/proc/asound/{card}/eld#0")).unwrap_or_default();
    // Only `hdmi:` takes the flags that mark a compressed stream.
    Some(tv_output(format!("alsa/sysdefault:CARD={card}"), format!("alsa/hdmi:CARD={card}"), &told))
}

fn tv_output(device: String, passthrough_device: String, told: &str) -> Output {
    let (channels, formats) = eld(told);
    Output { id: "tv".into(), kind: Kind::Tv, name: String::new(), device, passthrough_device, channels: channels.unwrap_or(2), formats }
}

/// The HDMI or DisplayPort socket of a PC with a screen in it: one sound card has several.
#[cfg(target_os = "linux")]
fn pc_tv(listing: &str) -> Option<Output> {
    let inputs = fs::read_dir("/sys/class/input").ok()?.flatten();
    let (card, number) = inputs.filter(|input| input.file_name().to_string_lossy().starts_with("event")).find_map(|input| {
        let name = fs::read_to_string(input.path().join("device/name")).ok()?;
        let socket = pc_socket(name.trim(), listing)?;
        filled(&Path::new("/dev/input").join(input.file_name())).then_some(socket)
    })?;
    let files = fs::read_dir(format!("/proc/asound/{card}")).ok()?.flatten();
    let told = files.filter(|f| f.file_name().to_string_lossy().starts_with("eld#")).filter_map(|f| fs::read_to_string(f.path()).ok());
    let told = told.into_iter().find(|t| t.lines().any(|l| l.split_whitespace().eq(["monitor_present", "1"])));
    let device = format!("alsa/hdmi:CARD={card},DEV={number}");
    Some(tv_output(device.clone(), device, &told.unwrap_or_default()))
}

/// The card and ALSA's `hdmi` number of a socket the kernel names, such as "HDA Intel PCH HDMI/DP,pcm=3".
fn pc_socket<'a>(name: &str, listing: &'a str) -> Option<(&'a str, u32)> {
    let (card, pcm) = name.split_once(" HDMI/DP,pcm=")?;
    let (id, _) = cards(listing).find(|(_, name)| name.strip_prefix("HDA-Intel - ") == Some(card))?;
    // The HDMI devices of these cards are 3, then 7 and up.
    match pcm.parse().ok()? {
        3 => Some((id, 0)),
        pcm => Some((id, u32::checked_sub(pcm, 6)?)),
    }
}

/// Whether something is plugged in a socket.
#[cfg(target_os = "linux")]
fn filled(socket: &Path) -> bool {
    // EVIOCGSW: the state of the switches, two bytes of them.
    const SWITCHES: libc::Ioctl = 0x8002_451b_u32 as libc::Ioctl;
    let Ok(file) = fs::File::open(socket) else { return false };
    let mut state = 0u16;
    // SAFETY: the kernel writes at most the two bytes its size names.
    unsafe { libc::ioctl(file.as_raw_fd(), SWITCHES, &raw mut state) >= 0 && state != 0 }
}

/// PCM channels and compressed formats of what the TV says it accepts, as ALSA prints its ELD.
fn eld(listing: &str) -> (Option<u8>, Vec<&'static str>) {
    let (mut channels, mut formats, mut pcm) = (None, Vec::new(), false);
    for line in listing.lines() {
        let mut words = line.split_whitespace();
        let (Some(key), Some(value)) = (words.next(), words.next()) else { continue };
        if key.ends_with("_coding_type") {
            pcm = value == "[0x1]";
            let format = match value {
                "[0x2]" => "ac3",
                "[0x7]" => "dts",
                "[0xa]" => "eac3",
                "[0xb]" => "dts-hd",
                "[0xc]" => "truehd",
                _ => continue,
            };
            if !formats.contains(&format) {
                formats.push(format);
            }
        } else if pcm && key.ends_with("_channels") {
            channels = channels.max(value.parse().ok());
        }
    }
    (channels, formats)
}

/// The most channels a USB card says it plays.
fn stream_channels(listing: &str) -> u8 {
    let playback = listing.split_once("Playback:").map_or("", |(_, rest)| rest.split("Capture:").next().unwrap_or(rest));
    playback.lines().filter_map(|l| l.trim().strip_prefix("Channels: ")?.parse().ok()).max().unwrap_or(2)
}

/// The USB cards of `/proc/asound/cards`.
fn usb_cards(listing: &str) -> Vec<Output> {
    cards(listing)
        .filter_map(|(id, name)| {
            let name = name.strip_prefix("USB-Audio - ")?;
            Some(Output {
                id: format!("usb:{id}"),
                kind: Kind::Usb,
                name: name.into(),
                device: format!("alsa/sysdefault:CARD={id}"),
                passthrough_device: String::new(),
                channels: 2,
                formats: Vec::new(),
            })
        })
        .collect()
}

/// The headsets BlueALSA can play to now.
#[cfg(target_os = "linux")]
fn headsets(bus: &Connection) -> Vec<Output> {
    // Without the daemon or a headset there is simply none.
    let Ok(pcms) = Objects::load(bus, "org.bluealsa", "/org/bluealsa") else { return Vec::new() };
    let devices = Objects::load(bus, "org.bluez", "/").ok();
    pcms.all("org.bluealsa.PCM1")
        .into_iter()
        .filter(|(_, pcm)| prop::<String>(pcm, "Mode").is_some_and(|m| m == "sink"))
        .filter_map(|(_, pcm)| {
            let path = prop::<zbus::zvariant::OwnedObjectPath>(pcm, "Device")?;
            let address = address(path.as_str())?;
            let device = devices.as_ref().and_then(|d| d.get(path.as_str(), "org.bluez.Device1"));
            let name = device.and_then(|d| prop(d, "Alias")).unwrap_or_else(|| address.clone());
            Some(headset(&address, name))
        })
        .collect()
}

pub fn headset(address: &str, name: String) -> Output {
    Output {
        id: format!("bt:{address}"),
        kind: Kind::Headset,
        name,
        device: format!("alsa/bluealsa:DEV={address},PROFILE=a2dp"),
        passthrough_device: String::new(),
        channels: 2,
        formats: Vec::new(),
    }
}

/// `/org/bluez/hci0/dev_AA_BB_…` to `AA:BB:…`.
fn address(path: &str) -> Option<String> {
    Some(path.rsplit_once("/dev_")?.1.replace('_', ":"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(id: &str, kind: Kind) -> Output {
        Output { id: id.into(), kind, ..headset(id, id.into()) }
    }

    #[test]
    fn the_level_of_before_goes_to_the_tv() {
        let (mut sound, mut choice, mut before) = (Sound::default(), Choice::default(), Some(35));
        sound.update(vec![out("usb", Kind::Usb), out("tv", Kind::Tv)], &choice);
        sound.adopt_volume(&mut before, &mut choice);
        assert_eq!(before, Some(35), "not for the USB card");
        sound.pick("tv", &mut choice);
        sound.adopt_volume(&mut before, &mut choice);
        assert_eq!((sound.volume(&choice), before), (35, None));
    }

    #[test]
    fn a_headset_takes_over_and_gives_back() {
        let (tv, usb, a, b) = (out("tv", Kind::Tv), out("usb", Kind::Usb), out("a", Kind::Headset), out("b", Kind::Headset));
        let (mut sound, mut choice) = (Sound::default(), Choice::default());
        let now = |sound: &mut Sound, choice: &Choice, list: &[&Output]| {
            sound.update(list.iter().map(|&o| o.clone()).collect(), choice);
            sound.current().map(|o| o.id.clone()).unwrap_or_default()
        };
        assert_eq!(now(&mut sound, &choice, &[&tv, &usb]), "tv");
        sound.pick("usb", &mut choice);
        assert_eq!(now(&mut sound, &choice, &[&tv, &usb, &a]), "a");
        assert_eq!(now(&mut sound, &choice, &[&tv, &usb, &a, &b]), "b");
        assert_eq!(now(&mut sound, &choice, &[&tv, &usb, &a]), "usb");
        // Picked by hand while a headset is there, it stays.
        sound.pick("tv", &mut choice);
        assert_eq!(now(&mut sound, &choice, &[&tv, &a]), "tv");
        // Kept over a restart of the app too.
        assert_eq!(now(&mut Sound::default(), &choice, &[&tv, &a]), "tv");
        sound.pick("a", &mut choice);
        assert_eq!(choice.output.as_deref(), Some("tv"));
        assert_eq!(now(&mut sound, &choice, &[&tv, &usb, &a]), "a");
        assert_eq!(now(&mut Sound::default(), &choice, &[&tv, &a]), "a");
        assert_eq!(sound.update(vec![tv.clone(), usb.clone()], &choice), Update::HeadsetLost);
        assert_eq!(sound.update(vec![tv.clone()], &choice), Update::Changed);
        sound.set_volume(80, &mut choice);
        assert_eq!(sound.volume(&choice), 80);
        sound.update(vec![tv.clone(), a.clone()], &choice);
        assert_eq!(sound.volume(&choice), UNHEARD_VOLUME);
    }

    #[test]
    fn a_tv_that_comes_later_is_used_unless_a_headset_is() {
        let (tv, a) = (out("tv", Kind::Tv), out("a", Kind::Headset));
        let (mut sound, choice) = (Sound::default(), Choice::default());
        assert!(sound.update(Vec::new(), &choice) == Update::Same && sound.mix(&choice).is_none());
        sound.update(vec![tv.clone()], &choice);
        assert_eq!(sound.mix(&choice).unwrap().device, tv.device);
        sound.update(vec![tv.clone(), a.clone()], &choice);
        sound.update(vec![a.clone()], &choice);
        sound.update(vec![tv, a.clone()], &choice);
        assert_eq!(sound.mix(&choice).unwrap().device, a.device);
    }

    #[test]
    fn the_mix_follows_what_the_output_takes() {
        let tv = Output {
            channels: 8,
            formats: vec!["ac3", "dts"],
            passthrough_device: "bits".into(),
            device: "pcm".into(),
            ..out("tv", Kind::Tv)
        };
        let mix = |output: &Output, channels, passthrough| {
            let choice = Choice { channels, passthrough, ..Choice::default() };
            let mut sound = Sound::default();
            sound.update(vec![output.clone()], &choice);
            sound.mix(&choice).map(|m| (m.device, m.channels, m.spdif)).unwrap()
        };
        assert_eq!(mix(&tv, Channels::Auto, false), ("pcm".into(), "7.1,5.1,stereo", String::new()));
        assert_eq!(mix(&tv, Channels::Surround, true), ("bits".into(), "5.1,stereo", "ac3,dts".into()));
        assert_eq!(mix(&tv, Channels::Stereo, false).1, "stereo");
        assert_eq!(mix(&headset("x", "x".into()), Channels::Surround, true).1, "stereo");
        assert_eq!(mix(&Output { channels: 2, ..tv.clone() }, Channels::Surround, false).1, "stereo");
    }

    #[test]
    fn comfort_follows_the_output() {
        let tv = Output { formats: vec!["ac3"], passthrough_device: "bits".into(), ..out("tv", Kind::Tv) };
        let mut choice = Choice { night: true, level: true, ..Choice::default() };
        let mut sound = Sound::default();
        sound.update(vec![tv, out("a", Kind::Headset)], &choice);
        sound.shift_delay(-4, &mut choice);
        let mix = sound.mix(&choice).unwrap();
        assert!((mix.delay + 0.1).abs() < 1e-9);
        assert!(mix.filters.starts_with("lavfi=[aformat=channel_layouts=stereo,dynaudnorm") && mix.filters.contains(",acompressor"));
        sound.pick("tv", &mut choice);
        assert_eq!(sound.delay(&choice), 0);
        choice.passthrough = true;
        assert!(sound.mix(&choice).unwrap().filters.contains("acompressor"));
        sound.pick("a", &mut choice);
        sound.shift_delay(4, &mut choice);
        assert!(choice.delays.is_empty());
    }

    #[test]
    fn the_tv_says_what_it_takes() {
        let listing = "monitor_name\t\tTV\nsad_count\t\t3\nsad0_coding_type\t[0x1] LPCM\nsad0_channels\t\t6\n\
                       sad1_coding_type\t[0x2] AC-3\nsad1_channels\t\t8\nsad2_coding_type\t[0xb] DTS-HD\n";
        assert_eq!(eld(listing), (Some(6), vec!["ac3", "dts-hd"]));
        assert_eq!(eld(""), (None, Vec::new()));
        let stream = "Playback:\n  Altset 1\n    Channels: 2\n  Altset 2\n    Channels: 6\nCapture:\n    Channels: 8\n";
        assert_eq!((stream_channels(stream), stream_channels("Capture:\n    Channels: 8\n")), (6, 2));
    }

    #[test]
    fn a_pc_has_several_sockets_on_one_card() {
        let listing = " 0 [PCH            ]: HDA-Intel - HDA Intel PCH\n                      HDA Intel PCH at 0x1 irq 1\n";
        assert_eq!(pc_socket("HDA Intel PCH HDMI/DP,pcm=3", listing), Some(("PCH", 0)));
        assert_eq!(pc_socket("HDA Intel PCH HDMI/DP,pcm=8", listing), Some(("PCH", 2)));
        assert_eq!(pc_socket("HDA Intel PCH Headphone", listing), None);
        assert_eq!(pc_socket("HDA NVidia HDMI/DP,pcm=3", listing), None);
    }

    #[test]
    fn the_cards_are_told_apart() {
        let cards = " 0 [vc4hdmi0       ]: vc4-hdmi - vc4-hdmi-0\n                      vc4-hdmi-0\n \
                      2 [Device         ]: USB-Audio - USB Audio Device\n                      C-Media\n";
        let found = usb_cards(cards);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].id.as_str(), found[0].name.as_str()), ("usb:Device", "USB Audio Device"));
        let two = " 0 [vc4hdmi1       ]: vc4-hdmi - vc4-hdmi-1\n 1 [vc4hdmi0       ]: vc4-hdmi - vc4-hdmi-0\n";
        assert_eq!((hdmi_card(1, two), hdmi_card(2, two)), (Some("vc4hdmi0"), Some("vc4hdmi1")));
        assert_eq!(hdmi_card(1, " 0 [vc4hdmi        ]: vc4-hdmi - vc4-hdmi\n"), Some("vc4hdmi"));
        assert_eq!(hdmi_card(1, cards), Some("vc4hdmi0"));
        assert_eq!(address("/org/bluez/hci0/dev_F1_00_00_00_00_02").as_deref(), Some("F1:00:00:00:00:02"));
    }
}
