//! Where the sound goes: the TV over HDMI, a USB card, or a Bluetooth headset through BlueALSA.

use std::fs;

use serde::{Deserialize, Serialize};
/// The system bus, where BlueALSA is.
pub use zbus::blocking::Connection;

use crate::bus::{Objects, prop};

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
    /// PCM channels it takes; `None` when it does not say.
    pub channels: Option<u8>,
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
    pub channels: Channels,
    pub passthrough: bool,
}

/// What mpv is told.
#[derive(Debug, PartialEq, Eq)]
pub struct Mix {
    pub device: String,
    pub channels: &'static str,
    pub spdif: String,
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

    /// Takes in what is there now; false when nothing changed.
    /// A headset that connects takes over, and gives back what was chosen when it leaves.
    pub fn update(&mut self, outputs: Vec<Output>, choice: &Choice) -> bool {
        if outputs == self.outputs {
            return false;
        }
        let find = |id: &str| outputs.iter().find(|o| o.id == id);
        let new = outputs.iter().find(|o| o.kind == Kind::Headset && !self.outputs.iter().any(|old| old.id == o.id));
        let next = new
            .or_else(|| find(&self.current).filter(|o| o.kind == Kind::Headset))
            .or_else(|| find(choice.output.as_deref()?))
            .or_else(|| find(&self.current))
            .or_else(|| outputs.first());
        self.current = next.map(|o| o.id.clone()).unwrap_or_default();
        self.outputs = outputs;
        true
    }

    pub fn pick(&mut self, id: &str, choice: &mut Choice) {
        let Some(output) = self.outputs.iter().find(|o| o.id == id) else { return };
        if output.kind != Kind::Headset {
            choice.output = Some(id.into());
        }
        self.current = id.into();
    }

    /// Whether 5.1 is worth offering: an output that says nothing may take it.
    pub fn surround(&self) -> bool {
        self.current().is_some_and(|o| o.channels.is_none_or(|n| n >= 6))
    }

    /// Whether the output in use decodes something itself.
    pub fn passes_through(&self) -> bool {
        self.current().is_some_and(|o| !o.formats.is_empty() && !o.passthrough_device.is_empty())
    }

    pub fn mix(&self, choice: &Choice) -> Option<Mix> {
        let output = self.current()?;
        let spdif = if choice.passthrough && self.passes_through() { output.formats.join(",") } else { String::new() };
        let channels = match (choice.channels, output.channels) {
            (Channels::Stereo, _) => "stereo",
            (Channels::Surround, None) => "5.1,stereo",
            (_, Some(8..)) if choice.channels == Channels::Auto => "7.1,5.1,stereo",
            (_, Some(6..)) => "5.1,stereo",
            (_, Some(_)) => "stereo",
            (_, None) => "auto-safe",
        };
        let device = if spdif.is_empty() { &output.device } else { &output.passthrough_device };
        Some(Mix { device: device.clone(), channels, spdif })
    }
}

/// The outputs of a box. `hdmi` is the port the screen is on, from 1; `bus` the system bus.
pub fn list(hdmi: Option<u32>, bus: Option<&Connection>) -> Vec<Output> {
    let cards = fs::read_to_string("/proc/asound/cards").unwrap_or_default();
    let tv = hdmi.and_then(|port| tv(port, &cards));
    let mut usb = usb_cards(&cards);
    // A microphone alone is a card too.
    usb.retain(|o| fs::exists(format!("/proc/asound/{}/pcm0p", &o.id["usb:".len()..])).unwrap_or(false));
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
    let (channels, formats) = eld(&fs::read_to_string(format!("/proc/asound/{card}/eld#0")).unwrap_or_default());
    Some(Output {
        id: "tv".into(),
        kind: Kind::Tv,
        name: String::new(),
        device: format!("alsa/sysdefault:CARD={card}"),
        // Only `hdmi:` takes the flags that mark a compressed stream.
        passthrough_device: format!("alsa/hdmi:CARD={card}"),
        channels,
        formats,
    })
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
                channels: None,
                formats: Vec::new(),
            })
        })
        .collect()
}

/// The headsets BlueALSA can play to now.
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
        channels: Some(2),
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
        sound.pick("a", &mut choice);
        assert_eq!(choice.output.as_deref(), Some("tv"));
        assert_eq!(now(&mut sound, &choice, &[&tv, &usb, &a]), "a");
    }

    #[test]
    fn the_mix_follows_what_the_output_takes() {
        let tv = Output {
            channels: Some(8),
            formats: vec!["ac3", "dts"],
            passthrough_device: "bits".into(),
            device: "pcm".into(),
            ..out("tv", Kind::Tv)
        };
        let mix = |output: &Output, channels, passthrough| {
            let choice = Choice { output: None, channels, passthrough };
            let mut sound = Sound::default();
            sound.update(vec![output.clone()], &choice);
            sound.mix(&choice).map(|m| (m.device, m.channels, m.spdif)).unwrap()
        };
        assert_eq!(mix(&tv, Channels::Auto, false), ("pcm".into(), "7.1,5.1,stereo", String::new()));
        assert_eq!(mix(&tv, Channels::Surround, true), ("bits".into(), "5.1,stereo", "ac3,dts".into()));
        assert_eq!(mix(&tv, Channels::Stereo, false).1, "stereo");
        assert_eq!(mix(&headset("x", "x".into()), Channels::Surround, true).1, "stereo");
        assert_eq!(mix(&Output { channels: None, ..tv.clone() }, Channels::Auto, false).1, "auto-safe");
    }

    #[test]
    fn the_tv_says_what_it_takes() {
        let listing = "monitor_name\t\tTV\nsad_count\t\t3\nsad0_coding_type\t[0x1] LPCM\nsad0_channels\t\t6\n\
                       sad1_coding_type\t[0x2] AC-3\nsad1_channels\t\t8\nsad2_coding_type\t[0xb] DTS-HD\n";
        assert_eq!(eld(listing), (Some(6), vec!["ac3", "dts-hd"]));
        assert_eq!(eld(""), (None, Vec::new()));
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
