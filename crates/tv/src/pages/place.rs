//! Which server: one that exists, or one this box runs.

use fliks_core::focus::Key;

use super::host::HostPage;
use super::list::{Head, ListView};
use super::{Cmd, Cx, Page};
use crate::cursor::Cursor;
use crate::first_start::Step;
use crate::sheet::{Sheet, row};
use crate::{AppWindow, Row, Screen, Title};

pub struct PlacePage {
    cursor: Cursor<Title>,
    view: ListView,
}

impl Default for PlacePage {
    fn default() -> Self {
        let mut cursor = Cursor::default();
        cursor.set(vec![Title::PlaceExisting, Title::PlaceHere], Vec::new());
        Self { cursor, view: ListView::default() }
    }
}

impl Page for PlacePage {
    fn screen(&self) -> Screen {
        Screen::List
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Back => cx.cmds.push(Cmd::Back),
            Key::Ok => cx.cmds.push(match self.cursor.current() {
                Some(Title::PlaceHere) => Cmd::Open(Box::new(HostPage::default())),
                _ => Cmd::Next(Step::Place),
            }),
            _ => {
                self.cursor.press(key);
            }
        }
    }

    fn render(&mut self, window: &AppWindow, _cx: &mut Cx) {
        let rows = [Title::PlaceExisting, Title::PlaceHere].map(|title| Row { title, ..row() });
        let mut sheet = Sheet::new(ListView::WIDTH);
        let focus = usize::from(self.cursor.current() == Some(&Title::PlaceHere));
        sheet.list(rows.into(), Some(focus), 2, &mut 0.0);
        self.view.draw(window, Head { title: Title::Place, logo: true, ..Head::default() }, sheet);
    }
}
