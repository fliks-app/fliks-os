//! The paired devices of the settings, by kind.

use fliks_core::focus::Key;
use fliks_system::bluetooth::{self as bt, Device, Kind};
use fliks_system::input;

use super::actions::{ActionsPage, Target};
use super::add::AddPage;
use super::learn::LearnPage;
use super::{Cmd, Cx};
use crate::cursor::Cursor;
use crate::sheet::{Sheet, row};
use crate::{Btn, Head, Note, Row, RowIcon, RowKind, Sub, notes};

#[derive(Clone, PartialEq)]
enum Item {
    Device(String),
    Add,
    Learn,
    Reset,
}

#[derive(Default)]
pub struct BluetoothPane {
    state: Option<Result<bt::State, bt::Error>>,
    /// Whether some control has an input device to learn.
    learnable: bool,
    /// The controls whose buttons can be reset.
    inputs: Vec<input::Device>,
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
        self.inputs = inputs;
        let devices = self.paired().iter().map(|d| Item::Device(d.address.clone())).collect();
        let buttons = if self.learnable { vec![Item::Add, Item::Learn, Item::Reset] } else { vec![Item::Add] };
        self.cursor.set(devices, buttons);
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
            Some(Item::Learn) => cx.cmds.push(Cmd::Open(Box::new(LearnPage::default()))),
            // Asked first: it can take away the only OK or Back.
            Some(Item::Reset) if self.note != Note::ResetAgain => self.note = Note::ResetAgain,
            Some(Item::Reset) => {
                let mut maps = cx.maps.write().unwrap_or_else(|e| e.into_inner());
                self.inputs.iter().for_each(|i| maps.reset(i.id));
                self.note = Note::Saved;
                if cx.prefs.save_maps(&maps).is_err() {
                    cx.cmds.push(Cmd::ActionFailed);
                }
            }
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
        sheet.list(rows, focus, 6, &mut self.offset);
        sheet.gap();
        let labels: &[Btn] = if self.learnable { &[Btn::AddDevice, Btn::Learn, Btn::ResetButtons] } else { &[Btn::AddDevice] };
        sheet.buttons(
            labels,
            match current {
                Some(Item::Add) => Some(Btn::AddDevice),
                Some(Item::Learn) => Some(Btn::Learn),
                Some(Item::Reset) => Some(Btn::ResetButtons),
                _ => None,
            },
        );
        match &self.state {
            Some(Err(e)) => notes::bluetooth(e),
            Some(Ok(s)) if s.powered.is_none() => Note::BluetoothMissing,
            _ if self.note != Note::None => self.note,
            Some(Ok(_)) if empty => Note::NoDevice,
            _ => Note::None,
        }
    }
}
