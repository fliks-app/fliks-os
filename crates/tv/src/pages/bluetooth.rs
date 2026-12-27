//! The paired devices of the settings, by kind.

use fliks_core::focus::Key;
use fliks_system::bluetooth::{self as bt, Device, Kind};
use fliks_system::input;

use super::actions::{ActionsPage, Target};
use super::add::AddPage;
use super::buttons::ButtonsPage;
use super::{Cmd, Cx};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::{Head, Note, Row, RowIcon, RowKind, Sub, Title, notes};

#[derive(Clone, PartialEq)]
enum Item {
    Device(String),
    Add,
    Learn,
}

#[derive(Default)]
pub struct BluetoothPane {
    state: Option<Result<bt::State, bt::Error>>,
    /// Whether some control has an input device to learn.
    learnable: bool,
    note: Note,
    cursor: Cursor<Item>,
    offset: f32,
}

pub fn icon(kind: Kind) -> RowIcon {
    match kind {
        Kind::Remote => RowIcon::Remote,
        Kind::Keyboard => RowIcon::Keyboard,
        Kind::Gamepad => RowIcon::Gamepad,
        Kind::Headphones => RowIcon::Headphones,
        Kind::Other => RowIcon::Bluetooth,
    }
}

const GROUPS: [(Head, &[Kind]); 3] =
    [(Head::Remotes, &[Kind::Remote, Kind::Keyboard, Kind::Gamepad]), (Head::Sound, &[Kind::Headphones]), (Head::Others, &[Kind::Other])];

impl BluetoothPane {
    fn paired(&self) -> Vec<&Device> {
        let all = self.state.as_ref().and_then(|s| s.as_ref().ok()).map_or(&[][..], |s| &s.devices);
        GROUPS.iter().flat_map(|(_, kinds)| all.iter().filter(|d| d.paired && kinds.contains(&d.kind))).collect()
    }

    pub fn update(&mut self, state: Result<bt::State, bt::Error>, inputs: Vec<input::Device>) {
        self.state = Some(state);
        self.learnable = !inputs.is_empty();
        let devices = self.paired().into_iter().map(|d| Item::Device(d.address.clone()));
        let all = devices.chain(self.actions().into_iter().map(|a| a.0)).collect();
        self.cursor.set(all, Vec::new());
    }

    /// No Bluetooth here: nothing to add, but a remote may still have buttons to set.
    pub fn missing(&self) -> bool {
        self.state.as_ref().is_some_and(bt::missing)
    }

    /// What can be done, under the devices.
    fn actions(&self) -> Vec<(Item, Title)> {
        let add = (!self.missing()).then_some((Item::Add, Title::AddDevice));
        add.into_iter().chain(self.learnable.then_some((Item::Learn, Title::Buttons))).collect()
    }

    pub fn waiting(&self) -> bool {
        self.state.is_none()
    }

    /// False when the key leads nowhere.
    pub fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        if key != Key::Ok {
            let moved = self.cursor.press(key);
            self.note = if moved { Note::None } else { self.note };
            return moved;
        }
        match self.cursor.current() {
            Some(Item::Device(address)) => {
                if let Some(device) = self.paired().into_iter().find(|d| &d.address == address) {
                    cx.cmds.push(Cmd::Open(Box::new(ActionsPage::new(Target::Device(device.clone())))));
                }
            }
            Some(Item::Add) => cx.cmds.push(Cmd::Open(Box::new(AddPage::new()))),
            Some(Item::Learn) => cx.cmds.push(Cmd::Open(Box::new(ButtonsPage::default()))),
            None => {}
        }
        true
    }

    pub fn draw(&mut self, sheet: &mut Sheet, focused: bool) -> Note {
        let current = self.cursor.current().filter(|_| focused);
        let paired = self.paired();
        let mut rows = Vec::new();
        let mut focus = None;
        for (head, kinds) in GROUPS {
            let group: Vec<_> = paired.iter().filter(|d| kinds.contains(&d.kind)).collect();
            if !group.is_empty() {
                rows.push(Row { kind: RowKind::Header, head, ..row() });
            }
            for d in group {
                if current == Some(&Item::Device(d.address.clone())) {
                    focus = Some(rows.len());
                }
                rows.push(Row {
                    icon: icon(d.kind),
                    text: d.name.as_str().into(),
                    sub: if d.connected { Sub::Connected } else { Sub::NotConnected },
                    battery: d.battery.filter(|_| d.connected).map_or(-1, i32::from),
                    ..row()
                });
            }
        }
        let empty = rows.is_empty();
        for (item, title) in self.actions() {
            if current == Some(&item) {
                focus = Some(rows.len());
            }
            rows.push(Row { title, chevron: true, ..row() });
        }
        sheet.list(rows, focus, 7, &mut self.offset);
        match &self.state {
            _ if self.missing() => Note::None,
            Some(Err(e)) => notes::bluetooth(e),
            _ if self.note != Note::None => self.note,
            Some(Ok(_)) if empty => Note::NoDevice,
            _ => Note::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use fliks_system::remotes::DeviceId;

    use super::*;

    #[test]
    fn without_bluetooth_only_the_buttons_are_left_to_set() {
        let remote = input::Device {
            node: Default::default(),
            name: "TV".into(),
            id: DeviceId { vendor: 1, product: 1 },
            address: String::new(),
            cec: true,
            navigates: true,
            headset: false,
            gamepad: false,
        };
        let mut pane = BluetoothPane::default();
        for state in [Err(bt::Error::Unavailable), Ok(bt::State { powered: None, discovering: false, devices: vec![] })] {
            pane.update(state, vec![remote.clone()]);
            assert!(pane.cursor.current() == Some(&Item::Learn));
            let mut sheet = Sheet::new(728.0);
            assert!(pane.draw(&mut sheet, true) == Note::None);
            assert!(sheet.rows.len() == 1 && sheet.rows[0].title == Title::Buttons && sheet.rows[0].focused);
        }
    }
}
