//! What a titled page with one sheet shows.

use std::rc::Rc;

use slint::{ComponentHandle, VecModel};

use crate::draw::sync;
use crate::sheet::Sheet;
use crate::{AppWindow, Board, ListData, Note, Row, SheetButton, Title};

#[derive(Default)]
pub struct ListView {
    rows: Rc<VecModel<Row>>,
    buttons: Rc<VecModel<SheetButton>>,
}

#[derive(Default)]
pub struct Head<'a> {
    pub title: Title,
    pub name: &'a str,
    pub subtitle: &'a str,
    pub note: Note,
    pub code: &'a str,
    /// A step of the first setup: the title on the left, the rows `SETUP` wide.
    pub setup: bool,
    pub waiting: bool,
    /// Nothing found: the note goes to the middle.
    pub empty: bool,
    /// Drawn beside the rows, which are then `BESIDE` wide, with this pin of its header shown.
    pub board: Board,
    pub pin: u8,
}

impl ListView {
    pub const WIDTH: f32 = 1184.0;
    pub const SETUP: f32 = 900.0;
    pub const BESIDE: f32 = 620.0;
    /// Where the rows start, outside the setup.
    pub const TOP: f32 = 250.0;

    pub fn draw(&self, window: &AppWindow, head: Head, sheet: Sheet) {
        let data = window.global::<ListData>();
        data.set_title(head.title);
        data.set_name(head.name.into());
        data.set_subtitle(head.subtitle.into());
        data.set_note(head.note);
        data.set_code(head.code.into());
        data.set_setup(head.setup);
        data.set_waiting(head.waiting);
        data.set_empty(head.empty);
        data.set_board(head.board);
        data.set_pin(head.pin.into());
        sync(&self.rows, sheet.rows);
        sync(&self.buttons, sheet.buttons);
        data.set_rows(self.rows.clone().into());
        data.set_buttons(self.buttons.clone().into());
        data.set_buttons_y(sheet.buttons_y);
    }
}
