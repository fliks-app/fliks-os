//! What a titled page with one sheet shows.

use std::rc::Rc;

use slint::{ComponentHandle, VecModel};

use crate::draw::sync;
use crate::sheet::Sheet;
use crate::{AppWindow, ListData, Note, Row, SheetButton, Title};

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
    pub logo: bool,
    pub waiting: bool,
    /// Nothing found: the note goes to the middle.
    pub empty: bool,
}

impl ListView {
    pub const WIDTH: f32 = 1184.0;

    pub fn draw(&self, window: &AppWindow, head: Head, sheet: Sheet) {
        let data = window.global::<ListData>();
        data.set_title(head.title);
        data.set_name(head.name.into());
        data.set_subtitle(head.subtitle.into());
        data.set_note(head.note);
        data.set_code(head.code.into());
        data.set_logo(head.logo);
        data.set_waiting(head.waiting);
        data.set_empty(head.empty);
        sync(&self.rows, sheet.rows);
        sync(&self.buttons, sheet.buttons);
        data.set_rows(self.rows.clone().into());
        data.set_buttons(self.buttons.clone().into());
        data.set_buttons_y(sheet.buttons_y);
    }
}
