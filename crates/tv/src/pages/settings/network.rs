use fliks_core::focus::Key;

use super::{Pane, run};
use crate::pages::Cx;
use crate::pages::network::{self, Item, NetworkPane};
use crate::sheet::Sheet;
use crate::{Btn, Note};

const BUTTONS: [(Item, Btn); 3] = [(Item::Other, Btn::OtherNetwork), (Item::Save, Btn::AddNetwork), (Item::Advanced, Btn::Advanced)];

#[derive(Default)]
pub struct Network {
    links: NetworkPane,
    busy: bool,
}

impl Pane for Network {
    fn refresh(&mut self, tick: u32, cx: &mut Cx) {
        if self.busy {
            return;
        }
        self.busy = true;
        let sys = cx.sys.clone();
        run(
            cx,
            move || {
                if tick % 10 == 1 {
                    sys.scan();
                }
                network::snapshot(sys.as_ref())
            },
            |pane: &mut Self, _, snapshot| {
                pane.busy = false;
                pane.links.update(snapshot, &[Item::Other, Item::Save, Item::Advanced]);
            },
        );
    }

    fn key(&mut self, key: Key, cx: &mut Cx) -> bool {
        self.links.key(key, cx)
    }

    fn draw(&mut self, sheet: &mut Sheet, focused: bool, _cx: &mut Cx) -> Note {
        let note = self.links.draw(sheet, true, focused, None);
        self.links.buttons(sheet, &BUTTONS, focused);
        note
    }

    fn waiting(&self) -> bool {
        self.links.waiting()
    }
}
