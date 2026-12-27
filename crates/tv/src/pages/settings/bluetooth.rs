use fliks_core::focus::Key;
use fliks_system::bluetooth as bt;
use fliks_system::input;

use super::{Pane, run};
use crate::Note;
use crate::pages::Cx;
use crate::pages::bluetooth::BluetoothPane;
use crate::sheet::Sheet;

#[derive(Default)]
pub struct Bluetooth {
    devices: BluetoothPane,
    busy: bool,
}

impl Bluetooth {
    pub fn missing(&self) -> bool {
        self.devices.missing()
    }
}

impl Pane for Bluetooth {
    fn refresh(&mut self, _tick: u32, cx: &mut Cx) {
        if self.busy {
            return;
        }
        self.busy = true;
        let sys = cx.sys.clone();
        run(
            cx,
            move || (sys.bluetooth(), sys.inputs()),
            |pane: &mut Self, _, (state, inputs): (Result<bt::State, bt::Error>, Vec<input::Device>)| {
                pane.busy = false;
                pane.devices.update(state, inputs);
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        self.devices.key(key, cx)
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, _cx: &mut Cx) -> Note {
        self.devices.draw(sheet, focused)
    }

    fn waiting(&self) -> bool {
        self.devices.waiting()
    }
}
