//! "Set up buttons": the actions of a remote, one is chosen and taught.

use std::time::Duration;

use fliks_core::focus::Key;
use fliks_system::bluetooth as bt;
use fliks_system::input;
use fliks_system::remotes::{DeviceId, UserMaps};
use slint::{ComponentHandle, Timer, TimerMode};

use super::learn::{LearnPage, TIMED_OUT};
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page, remote_key};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::system::System;
use crate::{AppWindow, Btn, Head as Heading, Note, Row, Screen, Sub, Title, WelcomeData};

pub const KEYS: [Key; 15] = [
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Ok,
    Key::Back,
    Key::Home,
    Key::Menu,
    Key::PlayPause,
    Key::Rewind,
    Key::Forward,
    Key::VolumeUp,
    Key::VolumeDown,
    Key::Mute,
    Key::Power,
];
const VISIBLE: usize = 5;

/// A connected remote and its name; `None` is the TV's.
pub type Remote = (DeviceId, Option<String>);

/// The name Bluetooth knows wins: it can be changed there.
fn named(inputs: Vec<input::Device>, paired: &[bt::Device]) -> Vec<Remote> {
    let mut all: Vec<Remote> = Vec::new();
    for d in inputs.into_iter().filter(|d| !d.headset) {
        if all.iter().any(|r| r.0 == d.id) {
            continue;
        }
        let own = paired.iter().find(|p| !d.address.is_empty() && p.address.eq_ignore_ascii_case(&d.address));
        all.push((d.id, (!d.cec).then(|| own.map_or(d.name, |p| p.name.clone()))));
    }
    all
}

/// Blocking: to be called off the UI thread.
pub fn remotes(sys: &dyn System) -> Vec<Remote> {
    named(sys.inputs(), &sys.bluetooth().map(|s| s.devices).unwrap_or_default())
}

/// What to call a connected remote; `tv` names the TV's.
pub fn name_of<'a>(remotes: &'a [Remote], id: DeviceId, tv: &'a str) -> Option<&'a str> {
    remotes.iter().find(|r| r.0 == id).map(|r| r.1.as_deref().unwrap_or(tv))
}

/// Whose buttons were taught `key`, among the connected remotes.
fn taught_on(maps: &UserMaps, remotes: &[Remote], key: Key, tv: &str) -> String {
    let taught = remotes.iter().filter(|r| maps.taught(r.0, key).next().is_some());
    taught.filter_map(|r| name_of(remotes, r.0, tv)).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, PartialEq)]
enum Item {
    Key(usize),
    Reset,
}

#[derive(Default)]
pub struct ButtonsPage {
    cursor: Cursor<Item>,
    remotes: Vec<Remote>,
    reading: bool,
    timer: Timer,
    note: Note,
    offset: f32,
    view: ListView,
}

impl ButtonsPage {
    fn follow(&mut self, cx: &Cx) {
        let taught = *cx.maps.read().unwrap_or_else(|e| e.into_inner()) != UserMaps::default();
        let rows = (0..KEYS.len()).map(Item::Key).collect();
        self.cursor.set(rows, if taught { vec![Item::Reset] } else { Vec::new() });
    }

    /// Remotes come and go to save their battery.
    fn read(&mut self, cx: &mut Cx) {
        if std::mem::replace(&mut self.reading, true) {
            return;
        }
        let sys = cx.sys.clone();
        cx.run(move || remotes(sys.as_ref()), |page: &mut Self, _, remotes| (page.remotes, page.reading) = (remotes, false));
    }

    fn reset(&mut self, cx: &mut Cx) {
        // Asked first: it can take away the only OK or Back.
        if self.note != Note::ResetAgain {
            self.note = Note::ResetAgain;
            return;
        }
        let mut maps = cx.maps.write().unwrap_or_else(|e| e.into_inner());
        // All of them: one asleep now would otherwise keep its buttons.
        *maps = UserMaps::default();
        self.note = Note::Saved;
        if cx.prefs.save_maps(&maps).is_err() {
            cx.cmds.push(Cmd::ActionFailed);
        }
    }
}

impl Page for ButtonsPage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn load(&mut self, cx: &mut Cx) {
        self.follow(cx);
        self.read(cx);
        cx.after(&self.timer, TimerMode::Repeated, Duration::from_secs(1), Self::read);
    }

    fn returned(&mut self, _changed: bool, cx: &mut Cx) {
        self.read(cx);
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        self.follow(cx);
        match (key, self.cursor.current().cloned()) {
            (Key::Back, _) => cx.cmds.push(Cmd::Back),
            (Key::Ok, Some(Item::Key(i))) => {
                self.note = Note::None;
                cx.cmds.push(Cmd::Open(Box::new(LearnPage::single(KEYS[i]))));
            }
            (Key::Ok, Some(Item::Reset)) => self.reset(cx),
            _ => {
                if self.cursor.press(key) {
                    self.note = Note::None;
                }
            }
        }
    }

    /// How a press to teach ended, when nothing was kept.
    fn chosen(&mut self, outcome: usize, _cx: &mut Cx) {
        self.note = if outcome == TIMED_OUT { Note::NoPress } else { Note::Cancelled };
    }

    fn render(&mut self, window: &AppWindow, cx: &mut Cx) {
        self.follow(cx);
        let current = self.cursor.current().cloned().filter(|_| cx.focused);
        let maps = cx.maps.read().unwrap_or_else(|e| e.into_inner()).clone();
        let tv = window.global::<WelcomeData>().get_tv_remote();
        let rows = KEYS.iter().map(|&key| {
            let on = taught_on(&maps, &self.remotes, key, &tv);
            // A remote asleep has no name, but what it was taught still holds.
            let sub = if maps.anyone_taught(key) { Sub::SetOn } else { Sub::None };
            Row { key: remote_key(key), sub, text: on.into(), chevron: true, ..row() }
        });
        let focus = match current {
            Some(Item::Key(i)) => Some(i),
            _ => None,
        };
        let mut sheet = Sheet::new(ListView::WIDTH);
        sheet.header(Heading::Actions);
        sheet.list(rows.collect(), focus, VISIBLE, &mut self.offset);
        if maps != UserMaps::default() {
            sheet.gap();
            sheet.buttons(&[Btn::ResetButtons], (current == Some(Item::Reset)).then_some(Btn::ResetButtons));
        }
        self.view.draw(window, Head { title: Title::Buttons, note: self.note, ..Head::default() }, sheet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: DeviceId = DeviceId { vendor: 1, product: 1 };
    const B: DeviceId = DeviceId { vendor: 2, product: 2 };

    #[test]
    fn a_row_names_the_remotes_taught_for_it() {
        let remotes = [(A, Some("A".to_string())), (B, None)];
        let mut maps = UserMaps::default();
        assert_eq!(taught_on(&maps, &remotes, Key::Menu, "TV"), "");
        maps.learn(A, 400, Key::Menu);
        maps.learn(B, 401, Key::Menu);
        assert_eq!(taught_on(&maps, &remotes, Key::Menu, "TV"), "A, TV");
        assert_eq!(taught_on(&maps, &[], Key::Menu, "TV"), "");
        assert!(maps.anyone_taught(Key::Menu) && !maps.anyone_taught(Key::Home));
    }

    #[test]
    fn a_renamed_remote_is_found_whatever_the_case_of_its_address() {
        let device = |id, address: &str, name: &str| input::Device {
            node: Default::default(),
            name: name.into(),
            id,
            address: address.into(),
            cec: false,
            navigates: true,
            headset: false,
            gamepad: false,
            letters: false,
        };
        let paired = bt::Device {
            address: "AA:BB".into(),
            name: "Salon".into(),
            kind: bt::Kind::Remote,
            paired: true,
            connected: true,
            battery: None,
            ready: true,
            seen: false,
            near: false,
        };
        // One remote may be two input devices, not next to each other.
        let inputs = vec![device(A, "aa:bb", "factory"), device(B, "", "Keys"), device(A, "aa:bb", "factory 2")];
        assert_eq!(named(inputs, &[paired]), [(A, Some("Salon".into())), (B, Some("Keys".into()))]);
    }
}
